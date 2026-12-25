use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::ProtoError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BillingMode {
    #[default]
    OutOnly,
    Bidirectional,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeRole {
    #[default]
    ServerProxy,
    LocalAgent,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgeConfig {
    pub node: EdgeNodeConfig,
    pub listen: ListenConfig,
    #[serde(default)]
    pub mode: EdgeModeConfig,
    pub origin: EdgeOriginLinkConfig,
    #[serde(default)]
    pub hub: Option<EdgeHubConfig>,
    #[serde(default)]
    pub limits: EdgeLimitsConfig,
    #[serde(default)]
    pub return_policy: ReturnPolicyConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgeNodeConfig {
    pub name: String,
    #[serde(default)]
    pub billing_mode: BillingMode,
    #[serde(default = "default_wan_iface")]
    pub wan_iface: String,
    #[serde(default = "default_edge_state_dir")]
    pub state_dir: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListenConfig {
    pub addr: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EdgeModeConfig {
    #[serde(default)]
    pub role: EdgeRole,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReturnPolicyConfig {
    #[serde(default = "default_gzip_ua_whitelist")]
    pub gzip_ua_whitelist: Vec<String>,
    /// Raw API key strings or `sha256:<hex>` hashes forced to plaintext `identity`.
    #[serde(default)]
    pub kill_switch_keys: Vec<String>,
    #[serde(default = "default_gzip_level")]
    pub gzip_level: u32,
}

impl Default for ReturnPolicyConfig {
    fn default() -> Self {
        Self {
            gzip_ua_whitelist: default_gzip_ua_whitelist(),
            kill_switch_keys: Vec::new(),
            gzip_level: default_gzip_level(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OriginConfig {
    pub node: OriginNodeConfig,
    pub origin: OriginServerConfig,
    #[serde(default)]
    pub panel: PanelConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OriginNodeConfig {
    pub name: String,
    #[serde(default = "default_origin_data_dir")]
    pub data_dir: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Serialize, Deserialize)]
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
        "*python-httpx*".into(),
        "*axios*".into(),
        "*undici*".into(),
        "*node-fetch*".into(),
        "*okhttp*".into(),
        "*go-http-client*".into(),
        "*reqwest*".into(),
        "*curl*".into(),
    ]
}
