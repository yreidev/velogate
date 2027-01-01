use std::path::{Path, PathBuf};

use schemars::{JsonSchema, schema_for};
use serde::{Deserialize, Serialize};

use crate::ProtoError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BillingMode {
    #[default]
    OutOnly,
    Bidirectional,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EdgeRole {
    #[default]
    ServerProxy,
    LocalAgent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OriginTransportMode {
    #[default]
    Http1,
    OriginLinkH2,
    OriginLinkQuic,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OriginEndpointConfig {
    pub id: String,
    pub url: String,
    #[serde(default)]
    pub shared_secret: String,
    #[serde(default = "default_origin_weight")]
    pub weight: u32,
    #[serde(default)]
    pub transport: OriginTransportMode,
    /// Optional QUIC UDP address (e.g. `127.0.0.1:9444`) when `transport = "origin_link_quic"`.
    #[serde(default)]
    pub quic_addr: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct EdgeConfig {
    pub node: EdgeNodeConfig,
    pub listen: ListenConfig,
    #[serde(default)]
    pub mode: EdgeModeConfig,
    pub origin: EdgeOriginLinkConfig,
    /// M3 multi-origin consistent-hash pool; when empty, uses `[origin]` as the single pool entry.
    #[serde(default)]
    pub origins: Vec<OriginEndpointConfig>,
    #[serde(default)]
    pub hub: Option<EdgeHubConfig>,
    #[serde(default)]
    pub limits: EdgeLimitsConfig,
    #[serde(default)]
    pub return_policy: ReturnPolicyConfig,
    /// Optional zero-SSH remote upgrade settings (release source/repo are pinned locally).
    #[serde(default)]
    pub upgrade: NodeUpgradeConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct NodeUpgradeConfig {
    #[serde(default = "default_upgrade_enabled")]
    pub enabled: bool,
    /// Pinned release provider (`"github"` or `"cnb"`). Never overridden by remote Panel commands.
    #[serde(default = "default_release_source")]
    pub source: String,
    /// Pinned release repository (`"owner/repo"`). Never overridden by remote Panel commands.
    #[serde(default = "default_release_repo")]
    pub repo: String,
    /// Preferred binary libc variant (`"auto"`, `"gnu"`, or `"musl"`).
    #[serde(default = "default_libc_mode")]
    pub libc: String,
}

impl Default for NodeUpgradeConfig {
    fn default() -> Self {
        Self {
            enabled: default_upgrade_enabled(),
            source: default_release_source(),
            repo: default_release_repo(),
            libc: default_libc_mode(),
        }
    }
}

fn default_upgrade_enabled() -> bool {
    true
}
fn default_release_source() -> String {
    "github".into()
}
fn default_release_repo() -> String {
    "yreidev/velogate".into()
}
fn default_libc_mode() -> String {
    "auto".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct EdgeHubConfig {
    /// Control-plane base URL, e.g. `http://127.0.0.1:9090` or `https://panel.example.com`.
    pub url: String,
    /// One-time bootstrap token issued by Panel for first-time registration.
    #[serde(default)]
    pub bootstrap_token: Option<String>,
    /// Persistent node token (or automatically saved to `<state_dir>/node-credential.json`).
    #[serde(default)]
    pub node_token: Option<String>,
    /// Pre-aggregation rollup flush interval in seconds (default 60s).
    #[serde(default = "default_rollup_interval_secs")]
    pub rollup_interval_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct EdgeNodeConfig {
    pub name: String,
    #[serde(default)]
    pub billing_mode: BillingMode,
    #[serde(default = "default_wan_iface")]
    pub wan_iface: String,
    #[serde(default = "default_edge_state_dir")]
    pub state_dir: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ListenConfig {
    pub addr: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct EdgeModeConfig {
    #[serde(default)]
    pub role: EdgeRole,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct EdgeOriginLinkConfig {
    /// Upstream VeloGate Origin base URL, e.g. `http://127.0.0.1:19443` or `https://origin.example.com:9443`.
    pub url: String,
    /// Shared HMAC-SHA256 secret matching Origin's `origin.shared_secret`.
    pub shared_secret: String,
    /// Optional explicit Origin identifier (defaults to `url`).
    #[serde(default)]
    pub id: Option<String>,
    /// Periodic capability refresh interval in seconds.
    #[serde(default = "default_cap_refresh_secs")]
    pub capability_refresh_secs: u64,
    /// Optional request timeout in seconds (0 = default 900s for long reasoning models).
    #[serde(default = "default_request_timeout_secs")]
    pub request_timeout_secs: u64,
    /// M3 transport backend (`http1` | `origin_link_h2` | `origin_link_quic`).
    #[serde(default)]
    pub transport: OriginTransportMode,
    /// Optional QUIC UDP address for `origin_link_quic` mode (e.g. `127.0.0.1:9444`).
    #[serde(default)]
    pub quic_addr: Option<String>,
    /// Consecutive transport failures before temporarily ejecting an unhealthy Origin.
    #[serde(default = "default_origin_fail_threshold")]
    pub fail_threshold: u32,
    /// Cooldown seconds before re-admitting an ejected Origin after health probe succeeds.
    #[serde(default = "default_origin_cooldown_secs")]
    pub cooldown_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct EdgeLimitsConfig {
    #[serde(default = "default_edge_base_cache_mb")]
    pub base_cache_mb: usize,
    #[serde(default = "default_blob_index_entries")]
    pub blob_index_entries: u64,
    #[serde(default = "default_max_inflight_body_mb")]
    pub max_inflight_body_mb: usize,
    #[serde(default = "default_spill_threshold_mb")]
    pub spill_threshold_mb: usize,
    #[serde(default = "default_min_compress_bytes")]
    pub min_compress_bytes: usize,
    #[serde(default = "default_max_window_log")]
    pub max_window_log: u32,
    #[serde(default = "default_compress_concurrency")]
    pub compress_concurrency: usize,
    #[serde(default = "default_compress_queue_timeout_ms")]
    pub compress_queue_timeout_ms: u64,
    #[serde(default = "default_max_bases_per_session")]
    pub max_bases_per_session: usize,
    #[serde(default)]
    pub decode_client_encoding: bool,
    #[serde(default = "default_session_headers")]
    pub session_headers: Vec<String>,
    /// M3 FastCDC hybrid content-defined chunking engine.
    #[serde(default = "default_true")]
    pub fastcdc_enabled: bool,
    #[serde(default = "default_chunk_index_entries")]
    pub chunk_index_entries: u64,
    #[serde(default = "default_fastcdc_min_chunk")]
    pub fastcdc_min_chunk: usize,
    #[serde(default = "default_fastcdc_avg_chunk")]
    pub fastcdc_avg_chunk: usize,
    #[serde(default = "default_fastcdc_max_chunk")]
    pub fastcdc_max_chunk: usize,
}

impl Default for EdgeLimitsConfig {
    fn default() -> Self {
        Self {
            base_cache_mb: default_edge_base_cache_mb(),
            blob_index_entries: default_blob_index_entries(),
            max_inflight_body_mb: default_max_inflight_body_mb(),
            spill_threshold_mb: default_spill_threshold_mb(),
            min_compress_bytes: default_min_compress_bytes(),
            max_window_log: default_max_window_log(),
            compress_concurrency: default_compress_concurrency(),
            compress_queue_timeout_ms: default_compress_queue_timeout_ms(),
            max_bases_per_session: default_max_bases_per_session(),
            decode_client_encoding: false,
            session_headers: default_session_headers(),
            fastcdc_enabled: true,
            chunk_index_entries: default_chunk_index_entries(),
            fastcdc_min_chunk: default_fastcdc_min_chunk(),
            fastcdc_avg_chunk: default_fastcdc_avg_chunk(),
            fastcdc_max_chunk: default_fastcdc_max_chunk(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ReturnPolicyConfig {
    #[serde(default = "default_gzip_ua_whitelist")]
    pub gzip_ua_whitelist: Vec<String>,
    /// Independent verified streaming Brotli UA whitelist (M3; opt-in for safety).
    #[serde(default)]
    pub br_ua_whitelist: Vec<String>,
    /// Independent verified streaming Zstd UA whitelist (M3; opt-in for safety).
    #[serde(default)]
    pub zstd_ua_whitelist: Vec<String>,
    /// Raw API key strings or `sha256:<hex>` hashes forced to plaintext `identity`.
    #[serde(default)]
    pub kill_switch_keys: Vec<String>,
    #[serde(default = "default_gzip_level")]
    pub gzip_level: u32,
    #[serde(default = "default_br_level")]
    pub br_level: u32,
    /// M3 SSE micro-batching window in ms (`0` = disabled, default `12`).
    #[serde(default = "default_sse_batch_max_delay_ms")]
    pub sse_batch_max_delay_ms: u32,
    /// M3 SSE micro-batching flush threshold in bytes (default `1536`).
    #[serde(default = "default_sse_batch_max_bytes")]
    pub sse_batch_max_bytes: usize,
    /// M3 SSE `: keep-alive` heartbeat throttling minimum interval in seconds (default `15`).
    #[serde(default = "default_sse_keepalive_min_secs")]
    pub sse_keepalive_min_interval_secs: u64,
    /// M3 static Zstd dictionary ID for bidirectional Origin -> Edge leg (`sse-v1`).
    #[serde(default = "default_resp_dict_id")]
    pub resp_dict_id: Option<String>,
}

impl Default for ReturnPolicyConfig {
    fn default() -> Self {
        Self {
            gzip_ua_whitelist: default_gzip_ua_whitelist(),
            br_ua_whitelist: Vec::new(),
            zstd_ua_whitelist: Vec::new(),
            kill_switch_keys: Vec::new(),
            gzip_level: default_gzip_level(),
            br_level: default_br_level(),
            sse_batch_max_delay_ms: default_sse_batch_max_delay_ms(),
            sse_batch_max_bytes: default_sse_batch_max_bytes(),
            sse_keepalive_min_interval_secs: default_sse_keepalive_min_secs(),
            resp_dict_id: default_resp_dict_id(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct OriginConfig {
    pub node: OriginNodeConfig,
    pub origin: OriginServerConfig,
    #[serde(default)]
    pub panel: PanelConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PanelConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_panel_listen_addr")]
    pub listen_addr: String,
    #[serde(default = "default_panel_admin_user")]
    pub admin_username: String,
    /// Optional initial admin password; if omitted on first boot, a random password is generated and logged once.
    #[serde(default)]
    pub admin_password: Option<String>,
    /// External URL shown in onboarding commands (defaults to `http://<listen_addr>`).
    #[serde(default)]
    pub public_hub_url: Option<String>,
    /// External Origin URL shown in Edge onboarding templates.
    #[serde(default)]
    pub public_origin_url: Option<String>,
    /// Shared secret embedded in generated Edge onboarding templates.
    #[serde(default)]
    pub origin_shared_secret: Option<String>,
    /// Optional dedicated read-only Bearer token for Prometheus `GET /metrics` scraping.
    #[serde(default)]
    pub metrics_token: Option<String>,
    /// Release source checked for update notifications and Origin/Panel self-upgrades (`"github"` or `"cnb"`).
    #[serde(default = "default_release_source")]
    pub release_source: String,
    /// Release repository checked for updates (`"owner/repo"`).
    #[serde(default = "default_release_repo")]
    pub release_repo: String,
}

impl Default for PanelConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            listen_addr: default_panel_listen_addr(),
            admin_username: default_panel_admin_user(),
            admin_password: None,
            public_hub_url: None,
            public_origin_url: None,
            origin_shared_secret: None,
            metrics_token: None,
            release_source: default_release_source(),
            release_repo: default_release_repo(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PanelStandaloneConfig {
    #[serde(default = "default_origin_data_dir")]
    pub data_dir: PathBuf,
    pub panel: PanelConfig,
}

impl PanelStandaloneConfig {
    pub fn from_toml_file(path: &Path) -> Result<Self, ProtoError> {
        let content = std::fs::read_to_string(path)
            .map_err(|e| ProtoError::Config(format!("failed to read {}: {e}", path.display())))?;
        toml::from_str(&content)
            .map_err(|e| ProtoError::Config(format!("invalid panel config: {e}")))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct OriginNodeConfig {
    pub name: String,
    #[serde(default = "default_origin_data_dir")]
    pub data_dir: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct OriginServerConfig {
    pub listen_addr: String,
    pub default_upstream: String,
    pub shared_secret: String,
    #[serde(default)]
    pub tls_cert_path: Option<PathBuf>,
    #[serde(default)]
    pub tls_key_path: Option<PathBuf>,
    #[serde(default = "default_origin_base_cache_mb")]
    pub base_cache_mb: usize,
    #[serde(default = "default_origin_blob_cache_mb")]
    pub blob_cache_mb: usize,
    /// M3 Origin FastCDC chunk cache budget in MiB.
    #[serde(default = "default_origin_chunk_cache_mb")]
    pub chunk_cache_mb: usize,
    /// M3 Optional QUIC UDP listen address for `origin-link` multiplexed tunnel (e.g. `0.0.0.0:9444`).
    #[serde(default)]
    pub quic_listen_addr: Option<String>,
    #[serde(default = "default_max_decompressed_mb")]
    pub max_decompressed_mb: usize,
    #[serde(default = "default_origin_decompress_concurrency")]
    pub decompress_concurrency: usize,
    #[serde(default = "default_auth_skew_secs")]
    pub auth_max_skew_secs: u64,
    #[serde(default = "default_request_timeout_secs")]
    pub request_timeout_secs: u64,
    #[serde(default)]
    pub routes: Vec<OriginRoute>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct OriginRoute {
    pub match_host: String,
    pub upstream: String,
    #[serde(default)]
    pub rewrite_host: Option<String>,
}

impl EdgeConfig {
    pub fn from_toml_file(path: &Path) -> Result<Self, ProtoError> {
        let content = std::fs::read_to_string(path)
            .map_err(|e| ProtoError::Config(format!("failed to read {}: {e}", path.display())))?;
        toml::from_str(&content)
            .map_err(|e| ProtoError::Config(format!("invalid edge config: {e}")))
    }
}

impl OriginConfig {
    pub fn from_toml_file(path: &Path) -> Result<Self, ProtoError> {
        let content = std::fs::read_to_string(path)
            .map_err(|e| ProtoError::Config(format!("failed to read {}: {e}", path.display())))?;
        toml::from_str(&content)
            .map_err(|e| ProtoError::Config(format!("invalid origin config: {e}")))
    }
}

/// Generate a JSON Schema (Draft 7) document for `edge.toml` validation and IDE autocomplete.
pub fn edge_config_schema_json() -> Result<String, ProtoError> {
    let schema = schema_for!(EdgeConfig);
    serde_json::to_string_pretty(&schema)
        .map_err(|e| ProtoError::Config(format!("failed to serialize edge schema: {e}")))
}

/// Generate a JSON Schema (Draft 7) document for `origin.toml` validation and IDE autocomplete.
pub fn origin_config_schema_json() -> Result<String, ProtoError> {
    let schema = schema_for!(OriginConfig);
    serde_json::to_string_pretty(&schema)
        .map_err(|e| ProtoError::Config(format!("failed to serialize origin schema: {e}")))
}

/// Generate a JSON Schema (Draft 7) document for standalone `panel.toml` validation.
pub fn panel_config_schema_json() -> Result<String, ProtoError> {
    let schema = schema_for!(PanelStandaloneConfig);
    serde_json::to_string_pretty(&schema)
        .map_err(|e| ProtoError::Config(format!("failed to serialize panel schema: {e}")))
}

fn default_wan_iface() -> String {
    "eth0".into()
}
fn default_edge_state_dir() -> PathBuf {
    PathBuf::from("/var/lib/velogate")
}
fn default_origin_data_dir() -> PathBuf {
    PathBuf::from("/var/lib/velogate-hub")
}
fn default_cap_refresh_secs() -> u64 {
    60
}
fn default_request_timeout_secs() -> u64 {
    900
}
fn default_edge_base_cache_mb() -> usize {
    192
}
fn default_blob_index_entries() -> u64 {
    500_000
}
fn default_max_inflight_body_mb() -> usize {
    128
}
fn default_spill_threshold_mb() -> usize {
    8
}
fn default_min_compress_bytes() -> usize {
    16 * 1024
}
fn default_max_window_log() -> u32 {
    22
}
fn default_compress_concurrency() -> usize {
    2
}
fn default_compress_queue_timeout_ms() -> u64 {
    1500
}
fn default_max_bases_per_session() -> usize {
    4
}
fn default_origin_base_cache_mb() -> usize {
    2048
}
fn default_origin_blob_cache_mb() -> usize {
    4096
}
fn default_max_decompressed_mb() -> usize {
    64
}
fn default_origin_decompress_concurrency() -> usize {
    16
}
fn default_auth_skew_secs() -> u64 {
    120
}
fn default_gzip_level() -> u32 {
    1
}
fn default_rollup_interval_secs() -> u64 {
    60
}
fn default_panel_listen_addr() -> String {
    "127.0.0.1:9090".into()
}
fn default_panel_admin_user() -> String {
    "admin".into()
}
fn default_true() -> bool {
    true
}
fn default_origin_weight() -> u32 {
    100
}
fn default_origin_fail_threshold() -> u32 {
    2
}
fn default_origin_cooldown_secs() -> u64 {
    15
}
fn default_chunk_index_entries() -> u64 {
    500_000
}
fn default_fastcdc_min_chunk() -> usize {
    4 * 1024
}
fn default_fastcdc_avg_chunk() -> usize {
    8 * 1024
}
fn default_fastcdc_max_chunk() -> usize {
    16 * 1024
}
fn default_origin_chunk_cache_mb() -> usize {
    1024
}
fn default_br_level() -> u32 {
    4
}
fn default_sse_batch_max_delay_ms() -> u32 {
    12
}
fn default_sse_batch_max_bytes() -> usize {
    1536
}
fn default_sse_keepalive_min_secs() -> u64 {
    15
}
fn default_resp_dict_id() -> Option<String> {
    Some("sse-v1".into())
}

fn default_session_headers() -> Vec<String> {
    vec![
        "x-claude-code-session-id".into(),
        "x-session-id".into(),
        "session_id".into(),
        "conversation_id".into(),
        "x-conversation-id".into(),
    ]
}

fn default_gzip_ua_whitelist() -> Vec<String> {
    vec![
        "*openai*".into(),
        "*anthropic*".into(),
        "*claude*".into(),
        "*codex*".into(),
        "*cursor*".into(),
        "*opencode*".into(),
        "*cline*".into(),
        "*roo*".into(),
        "*cherry*".into(),
        "*continue*".into(),
        "*litellm*".into(),
        "*langchain*".into(),
        "*aisdk*".into(),
        "*vercel*".into(),
        "*python-httpx*".into(),
        "*aiohttp*".into(),
        "*axios*".into(),
        "*undici*".into(),
        "*node-fetch*".into(),
        "*okhttp*".into(),
        "*go-http-client*".into(),
        "*reqwest*".into(),
        "*curl*".into(),
        "*bun/*".into(),
        "*deno/*".into(),
        "*electron*".into(),
        "*chrome*".into(),
        "*firefox*".into(),
        "*safari*".into(),
    ]
}
