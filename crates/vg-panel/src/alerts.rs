use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use bytes::Bytes;
use hmac::{Hmac, KeyInit, Mac};
use http::header::{AUTHORIZATION, CONTENT_TYPE, HOST, USER_AGENT};
use http::{Method, Request, Uri};
use http_body_util::{BodyExt, Full};
use hyper_util::rt::TokioIo;
use parking_lot::Mutex;
use sha2::Sha256;
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};
use tracing::{debug, info, warn};
use ulid::Ulid;
use vg_proto::{MetricRollupPayload, RuntimeNodeStats, UpgradePhase, UpgradeStatusPayload};

use crate::db::{AlertChannel, AlertChannelKind, AlertEventRecord, PanelDb, now_ms};
use crate::hub::ControlHub;

type HmacSha256 = Hmac<Sha256>;
const MAX_ALERT_RESP_BYTES: usize = 16 * 1024;
const ALERT_HTTP_TIMEOUT_SECS: u64 = 10;

pub struct AlertEngine {
    db: Arc<PanelDb>,
    hub: Arc<ControlHub>,
    /// Cooldown map: `(rule_key, dedup_scope) -> last_fired_at`.
    cooldowns: Mutex<HashMap<(String, String), Instant>>,
    /// Active grace timers for recently disconnected nodes (`node_id -> JoinHandle`).
    pending_offline: Mutex<HashMap<String, JoinHandle<()>>>,
    /// Nodes for which a `node_offline` firing alert has already been emitted (eligible for recovery).
    alerted_offline: Mutex<HashSet<String>>,
}

#[derive(Debug, Clone)]
pub struct AlertNotification {
    pub id: String,
    pub rule_key: String,
    pub severity: String,
    pub state: String,
    pub node_id: String,
    pub node_name: String,
    pub group_name: String,
    pub title: String,
    pub message: String,
    pub ts_ms: i64,
}

impl AlertEngine {
    pub fn new(db: Arc<PanelDb>, hub: Arc<ControlHub>) -> Arc<Self> {
        Arc::new(Self {
            db,
            hub,
            cooldowns: Mutex::new(HashMap::new()),
            pending_offline: Mutex::new(HashMap::new()),
            alerted_offline: Mutex::new(HashSet::new()),
        })
    }

    /// Called when an Edge node's primary WSS session connects.
    /// Cancels any pending offline grace timer and emits a recovery notification if needed.
    pub fn on_node_connected(self: &Arc<Self>, node_id: &str) {
        if let Some(handle) = self.pending_offline.lock().remove(node_id) {
            handle.abort();
        }
        let was_alerted = self.alerted_offline.lock().remove(node_id);
        if !was_alerted {
            return;
        }
        let Ok(rules) = self.db.get_alert_rules() else {
            return;
        };
        if !rules.enabled || !rules.node_recovery_enabled {
            return;
        }
        let (node_name, group_name) = self.resolve_node_labels(node_id);
        let engine = Arc::clone(self);
        let nid = node_id.to_string();
        tokio::spawn(async move {
            let notif = AlertNotification {
                id: format!("alt_{}", Ulid::generate().to_string().to_lowercase()),
                rule_key: "node_offline".into(),
                severity: "info".into(),
                state: "resolved".into(),
                node_id: nid,
                node_name: node_name.clone(),
                group_name,
                title: format!("[恢复] 节点 {node_name} 已重新上线"),
                message: format!("边缘节点 {node_name} 已恢复与 VeloGate 控制台的控制连接。"),
                ts_ms: now_ms(),
            };
            engine.dispatch_and_record(notif).await;
        });
    }

    /// Called when an Edge node's active WSS session disconnects.
    /// Waits `node_offline_grace_secs` before firing so brief A/B switches never false-alarm.
    pub fn on_node_disconnected(self: &Arc<Self>, node_id: &str) {
        let Ok(rules) = self.db.get_alert_rules() else {
            return;
        };
        if !rules.enabled || !rules.node_offline_enabled {
            return;
        }
        let grace = Duration::from_secs(rules.node_offline_grace_secs);
        let engine = Arc::clone(self);
        let nid = node_id.to_string();
        let handle = tokio::spawn(async move {
            tokio::time::sleep(grace).await;
            engine.pending_offline.lock().remove(&nid);
            if engine.hub.is_connected(&nid) {
                return;
            }
            let Ok(cur_rules) = engine.db.get_alert_rules() else {
                return;
            };
            if !cur_rules.enabled || !cur_rules.node_offline_enabled {
                return;
            }
            if !engine.check_and_mark_cooldown(
                "node_offline",
                &nid,
                Duration::from_secs(cur_rules.cooldown_secs),
            ) {
                return;
            }
            engine.alerted_offline.lock().insert(nid.clone());
            let (node_name, group_name) = engine.resolve_node_labels(&nid);
            let notif = AlertNotification {
                id: format!("alt_{}", Ulid::generate().to_string().to_lowercase()),
                rule_key: "node_offline".into(),
                severity: "critical".into(),
                state: "firing".into(),
                node_id: nid,
                node_name: node_name.clone(),
                group_name,
                title: format!("[告警] 节点 {node_name} 已离线"),
                message: format!(
                    "边缘节点 {node_name} 断开控制连接已超过 {} 秒，请检查网络、Nginx 或 systemd 服务状态。",
                    cur_rules.node_offline_grace_secs
                ),
                ts_ms: now_ms(),
            };
            engine.dispatch_and_record(notif).await;
        });

        let mut pending = self.pending_offline.lock();
        if let Some(prev) = pending.insert(node_id.to_string(), handle) {
            prev.abort();
        }
    }

    pub fn on_heartbeat(self: &Arc<Self>, node_id: &str, stats: &RuntimeNodeStats) {
        let Ok(rules) = self.db.get_alert_rules() else {
            return;
        };
        if !rules.enabled || !rules.high_rss_enabled {
            return;
        }
        let rss_mb = stats.rss_bytes / (1024 * 1024);
        if rss_mb < rules.high_rss_mb {
            return;
        }
        if !self.check_and_mark_cooldown(
            "high_rss",
            node_id,
            Duration::from_secs(rules.cooldown_secs),
        ) {
            return;
        }
        let (node_name, group_name) = self.resolve_node_labels(node_id);
        let threshold = rules.high_rss_mb;
        let engine = Arc::clone(self);
        let nid = node_id.to_string();
        tokio::spawn(async move {
            let notif = AlertNotification {
                id: format!("alt_{}", Ulid::generate().to_string().to_lowercase()),
                rule_key: "high_rss".into(),
                severity: "warning".into(),
                state: "firing".into(),
                node_id: nid,
                node_name: node_name.clone(),
                group_name,
                title: format!("[预警] 节点 {node_name} 内存占用过高 ({rss_mb} MiB)"),
                message: format!(
                    "边缘节点 {node_name} 当前常驻内存 {rss_mb} MiB，已达到告警阈值 {threshold} MiB（建议核查缓存预算与 systemd MemoryMax）。"
                ),
                ts_ms: now_ms(),
            };
            engine.dispatch_and_record(notif).await;
        });
    }

    pub fn on_rollup(self: &Arc<Self>, node_id: &str, rollup: &MetricRollupPayload) {
        let Ok(rules) = self.db.get_alert_rules() else {
            return;
        };
        if !rules.enabled {
            return;
        }
        let cooldown = Duration::from_secs(rules.cooldown_secs);

        if rules.high_409_enabled
            && rollup.retry_409_count >= rules.high_409_threshold
            && self.check_and_mark_cooldown("high_409", node_id, cooldown)
        {
            let (node_name, group_name) = self.resolve_node_labels(node_id);
            let retries = rollup.retry_409_count;
            let reqs = rollup.req_count;
            let threshold = rules.high_409_threshold;
            let engine = Arc::clone(self);
            let nid = node_id.to_string();
            tokio::spawn(async move {
                let notif = AlertNotification {
                    id: format!("alt_{}", Ulid::generate().to_string().to_lowercase()),
                    rule_key: "high_409".into(),
                    severity: "warning".into(),
                    state: "firing".into(),
                    node_id: nid,
                    node_name: node_name.clone(),
                    group_name,
                    title: format!("[预警] 节点 {node_name} 缓存补传激增 ({retries} 次)"),
                    message: format!(
                        "节点 {node_name} 在最近统计周期内发生 {retries} 次缓存补传（总请求 {reqs}，阈值 {threshold}），请检查源站缓存容量或重启状态。"
                    ),
                    ts_ms: now_ms(),
                };
                engine.dispatch_and_record(notif).await;
            });
        }

        if rules.high_retrans_enabled
            && rollup.origin_retrans_segs >= rules.high_retrans_threshold
            && self.check_and_mark_cooldown("high_retrans", node_id, cooldown)
        {
            let (node_name, group_name) = self.resolve_node_labels(node_id);
            let retrans = rollup.origin_retrans_segs;
            let threshold = rules.high_retrans_threshold;
            let engine = Arc::clone(self);
            let nid = node_id.to_string();
            tokio::spawn(async move {
                let notif = AlertNotification {
                    id: format!("alt_{}", Ulid::generate().to_string().to_lowercase()),
                    rule_key: "high_retrans".into(),
                    severity: "warning".into(),
                    state: "firing".into(),
                    node_id: nid,
                    node_name: node_name.clone(),
                    group_name,
                    title: format!("[预警] 节点 {node_name} 回源链路重传偏高 ({retrans})"),
                    message: format!(
                        "节点 {node_name} 最近周期回源丢包重传 {retrans} 段（阈值 {threshold}），可能触发额外出站流量计费，建议检查线路质量或切换 QUIC 传输。"
                    ),
                    ts_ms: now_ms(),
                };
                engine.dispatch_and_record(notif).await;
            });
        }
    }

    pub fn on_upgrade_status(
        self: &Arc<Self>,
        node_id: Option<&str>,
        fallback_name: &str,
        status: &UpgradeStatusPayload,
    ) {
        let Ok(rules) = self.db.get_alert_rules() else {
            return;
        };
        if !rules.enabled {
            return;
        }
        let (should_fire, severity, state, verb) = match status.phase {
            UpgradePhase::Failed => (rules.upgrade_failure_enabled, "critical", "firing", "失败"),
            UpgradePhase::RolledBack => {
                (rules.upgrade_failure_enabled, "warning", "firing", "已回滚")
            }
            UpgradePhase::Completed => (rules.upgrade_success_enabled, "info", "resolved", "成功"),
            _ => return,
        };
        if !should_fire {
            return;
        }
        let scope = format!(
            "{}:{}",
            node_id.unwrap_or("origin-host"),
            status.job_id.trim()
        );
        if !self.check_and_mark_cooldown("upgrade_result", &scope, Duration::from_secs(3600)) {
            return;
        }
        let (node_name, group_name) = match node_id {
            Some(nid) => self.resolve_node_labels(nid),
            None => (fallback_name.to_string(), String::new()),
        };
        let target = status.target_version.clone();
        let detail_msg = status.message.clone();
        let nid = node_id.unwrap_or("").to_string();
        let engine = Arc::clone(self);
        tokio::spawn(async move {
            let notif = AlertNotification {
                id: format!("alt_{}", Ulid::generate().to_string().to_lowercase()),
                rule_key: "upgrade_result".into(),
                severity: severity.into(),
                state: state.into(),
                node_id: nid,
                node_name: node_name.clone(),
                group_name,
                title: format!("[升级{verb}] {node_name} → {target}"),
                message: if detail_msg.is_empty() {
                    format!("节点 {node_name} 远程升级至 {target} {verb}。")
                } else {
                    format!("节点 {node_name} 远程升级至 {target} {verb}：{detail_msg}")
                },
                ts_ms: now_ms(),
            };
            engine.dispatch_and_record(notif).await;
        });
    }

    pub async fn send_test_channel(&self, channel: &AlertChannel) -> anyhow::Result<()> {
        let notif = AlertNotification {
            id: format!("alt_{}", Ulid::generate().to_string().to_lowercase()),
            rule_key: "test".into(),
            severity: "info".into(),
            state: "resolved".into(),
            node_id: String::new(),
            node_name: "VeloGate Panel".into(),
            group_name: String::new(),
            title: "[测试] VeloGate 告警通知渠道连通性验证".into(),
            message: format!(
                "这是一条来自 VeloGate Panel (v{}) 的测试通知。渠道「{}」已正确配置并可正常送达。",
                env!("CARGO_PKG_VERSION"),
                channel.name
            ),
            ts_ms: now_ms(),
        };
        deliver_to_channel(channel, &notif).await
    }

    async fn dispatch_and_record(&self, notif: AlertNotification) {
        let channels = match self.db.list_alert_channels() {
            Ok(list) => list.into_iter().filter(|c| c.enabled).collect::<Vec<_>>(),
            Err(e) => {
                warn!(error = %e, "Failed loading alert channels");
                Vec::new()
            }
        };

        let mut delivered = 0u32;
        let mut failed = 0u32;
        let mut last_error = String::new();

        for ch in &channels {
            match deliver_to_channel(ch, &notif).await {
                Ok(()) => {
                    delivered += 1;
                    debug!(channel = %ch.name, rule = %notif.rule_key, "Alert delivered");
                }
                Err(e) => {
                    failed += 1;
                    last_error = format!("{}: {}", ch.name, e);
                    warn!(channel = %ch.name, rule = %notif.rule_key, error = %e, "Alert delivery failed");
                }
            }
        }

        info!(
            rule = %notif.rule_key,
            state = %notif.state,
            node = %notif.node_name,
            delivered,
            failed,
            "Recorded alert event"
        );

        let rec = AlertEventRecord {
            id: notif.id,
            rule_key: notif.rule_key,
            severity: notif.severity,
            state: notif.state,
            node_id: notif.node_id,
            node_name: notif.node_name,
            group_name: notif.group_name,
            title: notif.title,
            message: notif.message,
            delivered_channels: delivered,
            failed_channels: failed,
            last_error,
            ts_ms: notif.ts_ms,
        };
        if let Err(e) = self.db.insert_alert_event(&rec) {
            warn!(error = %e, "Failed persisting alert event");
        }
    }

    fn resolve_node_labels(&self, node_id: &str) -> (String, String) {
        if let Ok(Some(node)) = self.db.get_node(node_id) {
            (node.effective_name().to_string(), node.group_name)
        } else {
            (node_id.to_string(), String::new())
        }
    }

    pub(crate) fn check_and_mark_cooldown(
        &self,
        rule_key: &str,
        scope: &str,
        cooldown: Duration,
    ) -> bool {
        let now = Instant::now();
        let mut map = self.cooldowns.lock();
        if map.len() > 2048 {
            map.retain(|_, t| now.duration_since(*t) < Duration::from_secs(86_400));
        }
        let key = (rule_key.to_string(), scope.to_string());
        if let Some(prev) = map.get(&key)
            && now.duration_since(*prev) < cooldown
        {
            return false;
        }
        map.insert(key, now);
        true
    }
}

/// Validate alert channel fields & enforce basic SSRF protection against loopback/metadata hosts.
pub fn validate_channel_config(
    kind: AlertChannelKind,
    target_url: &str,
    secret: &str,
    chat_id: &str,
) -> anyhow::Result<()> {
    match kind {
        AlertChannelKind::Telegram => {
            if secret.trim().is_empty() {
                anyhow::bail!("Telegram 渠道必须填写 Bot Token");
            }
            if chat_id.trim().is_empty() {
                anyhow::bail!("Telegram 渠道必须填写 Chat ID");
            }
            if !target_url.trim().is_empty() {
                validate_webhook_url(target_url.trim(), false)?;
            }
            Ok(())
        }
        AlertChannelKind::Webhook
        | AlertChannelKind::Feishu
        | AlertChannelKind::Dingtalk
        | AlertChannelKind::Wecom
        | AlertChannelKind::Bark => {
            if target_url.trim().is_empty() {
                anyhow::bail!("必须填写有效的 Webhook / 推送 URL");
            }
            validate_webhook_url(target_url.trim(), false)
        }
    }
}

fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback() || v4.is_link_local() || v4.is_unspecified() || v4.is_broadcast()
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || (v6.segments()[0] & 0xffc0) == 0xfe80 // link-local fe80::/10
                || v6.to_ipv4_mapped().is_some_and(|m| is_blocked_ip(IpAddr::V4(m)))
        }
    }
}

pub fn validate_webhook_url(url: &str, allow_loopback: bool) -> anyhow::Result<()> {
    let uri: Uri = url
        .parse()
        .map_err(|_| anyhow::anyhow!("URL 格式无效，请检查协议与域名"))?;
    let scheme = uri.scheme_str().unwrap_or("");
    if scheme != "https" && scheme != "http" {
        anyhow::bail!("仅支持 https:// 或 http:// 协议的推送地址");
    }
    let host = uri
        .host()
        .ok_or_else(|| anyhow::anyhow!("URL 缺少主机名"))?
        .trim_matches(['[', ']']);
    if host.is_empty() {
        anyhow::bail!("URL 缺少主机名");
    }
    if !allow_loopback {
        if host.eq_ignore_ascii_case("localhost") || host.ends_with(".localhost") {
            anyhow::bail!("出于安全限制，不允许推送至本机回环地址");
        }
        if let Ok(ip) = host.parse::<IpAddr>()
            && is_blocked_ip(ip)
        {
            anyhow::bail!("出于安全限制，不允许推送至回环或云元数据地址 ({ip})");
        }
    }
    Ok(())
}

fn format_plain_text(n: &AlertNotification) -> String {
    let mut lines = vec![n.title.clone(), n.message.clone()];
    if !n.group_name.is_empty() {
        lines.push(format!("分组：{}", n.group_name));
    }
    lines.push(format!("规则：{} | 状态：{}", n.rule_key, n.state));
    lines.join("\n")
}

fn format_markdown_text(n: &AlertNotification) -> String {
    let mut lines = vec![format!("### {}", n.title), n.message.clone()];
    if !n.group_name.is_empty() {
        lines.push(format!("- **分组**：{}", n.group_name));
    }
    lines.push(format!("- **规则**：`{}`（{}）", n.rule_key, n.state));
    lines.join("\n\n")
}

fn build_channel_payload(
    channel: &AlertChannel,
    notif: &AlertNotification,
) -> anyhow::Result<(String, Vec<u8>, Option<String>)> {
    let plain = format_plain_text(notif);
    let md = format_markdown_text(notif);

    match channel.kind {
        AlertChannelKind::Webhook => {
            let body = serde_json::to_vec(&serde_json::json!({
                "source": "velogate-panel",
                "id": notif.id,
                "rule_key": notif.rule_key,
                "severity": notif.severity,
                "state": notif.state,
                "node_id": notif.node_id,
                "node_name": notif.node_name,
                "group_name": notif.group_name,
                "title": notif.title,
                "message": notif.message,
                "ts_ms": notif.ts_ms,
            }))?;
            let auth = if channel.secret.trim().is_empty() {
                None
            } else {
                Some(format!("Bearer {}", channel.secret.trim()))
            };
            Ok((channel.target_url.trim().to_string(), body, auth))
        }
        AlertChannelKind::Telegram => {
            let base = if channel.target_url.trim().is_empty() {
                "https://api.telegram.org"
            } else {
                channel.target_url.trim().trim_end_matches('/')
            };
            let url = format!("{base}/bot{}/sendMessage", channel.secret.trim());
            let body = serde_json::to_vec(&serde_json::json!({
                "chat_id": channel.chat_id.trim(),
                "text": plain,
                "disable_web_page_preview": true,
            }))?;
            Ok((url, body, None))
        }
        AlertChannelKind::Feishu => {
            let mut payload = serde_json::json!({
                "msg_type": "text",
                "content": { "text": plain },
            });
            if !channel.secret.trim().is_empty() {
                let ts_sec = (now_ms() / 1000).to_string();
                let string_to_sign = format!("{ts_sec}\n{}", channel.secret.trim());
                let mut mac =
                    HmacSha256::new_from_slice(string_to_sign.as_bytes()).expect("hmac key");
                mac.update(&[]);
                let sign =
                    base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
                payload["timestamp"] = serde_json::Value::String(ts_sec);
                payload["sign"] = serde_json::Value::String(sign);
            }
            Ok((
                channel.target_url.trim().to_string(),
                serde_json::to_vec(&payload)?,
                None,
            ))
        }
        AlertChannelKind::Dingtalk => {
            let mut url = channel.target_url.trim().to_string();
            if !channel.secret.trim().is_empty() {
                let ts = now_ms().to_string();
                let string_to_sign = format!("{ts}\n{}", channel.secret.trim());
                let mut mac =
                    HmacSha256::new_from_slice(channel.secret.trim().as_bytes()).expect("hmac key");
                mac.update(string_to_sign.as_bytes());
                let raw_b64 =
                    base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
                let encoded_sign = percent_encode_query(&raw_b64);
                let sep = if url.contains('?') { '&' } else { '?' };
                url.push_str(&format!("{sep}timestamp={ts}&sign={encoded_sign}"));
            }
            let body = serde_json::to_vec(&serde_json::json!({
                "msgtype": "markdown",
                "markdown": {
                    "title": notif.title,
                    "text": md,
                }
            }))?;
            Ok((url, body, None))
        }
        AlertChannelKind::Wecom => {
            let body = serde_json::to_vec(&serde_json::json!({
                "msgtype": "markdown",
                "markdown": { "content": md }
            }))?;
            Ok((channel.target_url.trim().to_string(), body, None))
        }
        AlertChannelKind::Bark => {
            let body = serde_json::to_vec(&serde_json::json!({
                "title": notif.title,
                "body": notif.message,
                "group": "VeloGate",
            }))?;
            let auth = if channel.secret.trim().is_empty() {
                None
            } else {
                Some(format!("Bearer {}", channel.secret.trim()))
            };
            Ok((channel.target_url.trim().to_string(), body, auth))
        }
    }
}

fn percent_encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn build_tls_connector() -> TlsConnector {
    let provider = Arc::new(tokio_rustls::rustls::crypto::aws_lc_rs::default_provider());
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let mut cfg = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("rustls default protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    TlsConnector::from(Arc::new(cfg))
}

async fn deliver_to_channel(
    channel: &AlertChannel,
    notif: &AlertNotification,
) -> anyhow::Result<()> {
    let (url, body, auth_header) = build_channel_payload(channel, notif)?;
    post_json_bounded(&url, body, auth_header.as_deref(), false).await
}

async fn post_json_bounded(
    url: &str,
    body: Vec<u8>,
    auth_header: Option<&str>,
    allow_loopback: bool,
) -> anyhow::Result<()> {
    validate_webhook_url(url, allow_loopback)?;
    let uri: Uri = url.parse()?;
    let is_https = uri.scheme_str() == Some("https");
    let host = uri
        .host()
        .ok_or_else(|| anyhow::anyhow!("URL missing host"))?
        .to_string();
    let default_port = if is_https { 443 } else { 80 };
    let port = uri.port_u16().unwrap_or(default_port);
    let pq = uri.path_and_query().map_or("/", |p| p.as_str()).to_string();
    let host_header = if port == default_port {
        host.clone()
    } else {
        format!("{host}:{port}")
    };

    // Resolve DNS first and verify resolved IP isn't loopback/metadata (blocks DNS rebinding SSRF).
    let mut resolved_addrs = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::net::lookup_host((host.trim_matches(['[', ']']), port)),
    )
    .await
    .map_err(|_| anyhow::anyhow!("DNS lookup timed out"))??;
    let target_addr = resolved_addrs
        .find(|a| allow_loopback || !is_blocked_ip(a.ip()))
        .ok_or_else(|| anyhow::anyhow!("目标域名解析为受限地址，已拦截推送"))?;

    let tcp = tokio::time::timeout(Duration::from_secs(8), TcpStream::connect(target_addr))
        .await
        .map_err(|_| anyhow::anyhow!("connect timed out"))??;
    let _ = tcp.set_nodelay(true);

    let ua = format!("velogate-panel/{}", env!("CARGO_PKG_VERSION"));
    let mut req_b = Request::builder()
        .method(Method::POST)
        .uri(&pq)
        .header(HOST, &host_header)
        .header(USER_AGENT, &ua)
        .header(CONTENT_TYPE, "application/json; charset=utf-8");
    if let Some(auth) = auth_header {
        req_b = req_b.header(AUTHORIZATION, auth);
    }
    let req = req_b.body(Full::new(Bytes::from(body)))?;

    let resp = if is_https {
        let tls = build_tls_connector();
        let sni = ServerName::try_from(host.trim_matches(['[', ']']).to_string())?;
        let tls_stream = tokio::time::timeout(Duration::from_secs(8), tls.connect(sni, tcp))
            .await
            .map_err(|_| anyhow::anyhow!("TLS handshake timed out"))??;
        let (mut sender, conn) =
            hyper::client::conn::http1::handshake(TokioIo::new(tls_stream)).await?;
        let conn_task = tokio::spawn(async move {
            let _ = conn.await;
        });
        let r = tokio::time::timeout(
            Duration::from_secs(ALERT_HTTP_TIMEOUT_SECS),
            sender.send_request(req),
        )
        .await
        .map_err(|_| anyhow::anyhow!("request timed out"))??;
        let status = r.status();
        let snippet = read_bounded_snippet(r.into_body()).await;
        conn_task.abort();
        (status, snippet)
    } else {
        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tcp)).await?;
        let conn_task = tokio::spawn(async move {
            let _ = conn.await;
        });
        let r = tokio::time::timeout(
            Duration::from_secs(ALERT_HTTP_TIMEOUT_SECS),
            sender.send_request(req),
        )
        .await
        .map_err(|_| anyhow::anyhow!("request timed out"))??;
        let status = r.status();
        let snippet = read_bounded_snippet(r.into_body()).await;
        conn_task.abort();
        (status, snippet)
    };

    if !resp.0.is_success() {
        anyhow::bail!("远端返回 HTTP {}: {}", resp.0.as_u16(), resp.1);
    }
    Ok(())
}

async fn read_bounded_snippet(mut body: hyper::body::Incoming) -> String {
    let mut out = Vec::new();
    while let Some(Ok(frame)) = body.frame().await {
        if let Some(chunk) = frame.data_ref() {
            let take = chunk
                .len()
                .min(MAX_ALERT_RESP_BYTES.saturating_sub(out.len()));
            out.extend_from_slice(&chunk[..take]);
            if out.len() >= MAX_ALERT_RESP_BYTES {
                break;
            }
        }
    }
    String::from_utf8_lossy(&out)
        .chars()
        .take(200)
        .collect::<String>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webhook_ssrf_guard_blocks_loopback_and_cloud_metadata() {
        assert!(
            validate_webhook_url("https://open.feishu.cn/open-apis/bot/v2/hook/abc", false).is_ok()
        );
        assert!(validate_webhook_url("https://api.telegram.org/bot123/sendMessage", false).is_ok());
        assert!(validate_webhook_url("http://127.0.0.1:9090/api/auth/me", false).is_err());
        assert!(validate_webhook_url("http://localhost:8080/hook", false).is_err());
        assert!(validate_webhook_url("http://169.254.169.254/latest/meta-data/", false).is_err());
        assert!(validate_webhook_url("file:///etc/passwd", false).is_err());
    }

    #[test]
    fn channel_payloads_format_telegram_feishu_dingtalk_and_wecom_cleanly() {
        let notif = AlertNotification {
            id: "alt_1".into(),
            rule_key: "node_offline".into(),
            severity: "critical".into(),
            state: "firing".into(),
            node_id: "node_1".into(),
            node_name: "美西 DMIT".into(),
            group_name: "美西 GIA".into(),
            title: "[告警] 节点 美西 DMIT 已离线".into(),
            message: "断开超过 30 秒".into(),
            ts_ms: 1_798_200_000_000,
        };

        let tg = AlertChannel {
            id: "ch_1".into(),
            name: "TG".into(),
            kind: AlertChannelKind::Telegram,
            enabled: true,
            target_url: String::new(),
            secret: "123:TOKEN".into(),
            chat_id: "-10012345".into(),
            created_at_ms: 0,
            updated_at_ms: 0,
        };
        let (tg_url, tg_body, tg_auth) = build_channel_payload(&tg, &notif).unwrap();
        assert_eq!(tg_url, "https://api.telegram.org/bot123:TOKEN/sendMessage");
        assert!(tg_auth.is_none());
        let tg_json: serde_json::Value = serde_json::from_slice(&tg_body).unwrap();
        assert_eq!(tg_json["chat_id"], "-10012345");
        assert!(tg_json["text"].as_str().unwrap().contains("美西 GIA"));

        let dt = AlertChannel {
            id: "ch_2".into(),
            name: "DT".into(),
            kind: AlertChannelKind::Dingtalk,
            enabled: true,
            target_url: "https://oapi.dingtalk.com/robot/send?access_token=abc".into(),
            secret: "SECtest".into(),
            chat_id: String::new(),
            created_at_ms: 0,
            updated_at_ms: 0,
        };
        let (dt_url, dt_body, _) = build_channel_payload(&dt, &notif).unwrap();
        assert!(dt_url.contains("&timestamp=") && dt_url.contains("&sign="));
        let dt_json: serde_json::Value = serde_json::from_slice(&dt_body).unwrap();
        assert_eq!(dt_json["msgtype"], "markdown");

        let fs = AlertChannel {
            id: "ch_3".into(),
            name: "FS".into(),
            kind: AlertChannelKind::Feishu,
            enabled: true,
            target_url: "https://open.feishu.cn/open-apis/bot/v2/hook/xyz".into(),
            secret: "feishu-secret".into(),
            chat_id: String::new(),
            created_at_ms: 0,
            updated_at_ms: 0,
        };
        let (_, fs_body, _) = build_channel_payload(&fs, &notif).unwrap();
        let fs_json: serde_json::Value = serde_json::from_slice(&fs_body).unwrap();
        assert_eq!(fs_json["msg_type"], "text");
        assert!(fs_json["sign"].as_str().is_some_and(|s| !s.is_empty()));
    }

    #[test]
    fn cooldown_deduplicates_within_window() {
        let dir = std::env::temp_dir().join(format!("vg-alert-cd-{}", Ulid::generate()));
        let (db, _) = PanelDb::open(&dir, "admin", Some("pass-123456")).unwrap();
        let hub = ControlHub::new();
        let engine = AlertEngine::new(db, hub);

        assert!(engine.check_and_mark_cooldown("high_409", "n1", Duration::from_secs(60)));
        assert!(!engine.check_and_mark_cooldown("high_409", "n1", Duration::from_secs(60)));
        assert!(engine.check_and_mark_cooldown("high_409", "n2", Duration::from_secs(60)));
        assert!(engine.check_and_mark_cooldown("high_retrans", "n1", Duration::from_secs(60)));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
