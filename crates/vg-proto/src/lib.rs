pub mod auth;
pub mod blobs;
pub mod capabilities;
pub mod config;
pub mod control;
pub mod headers;
pub mod tunnel;

use thiserror::Error;

pub use auth::{
    TLS_CHANNEL_BINDING_LABEL, sign_auth, sign_auth_bound, sign_server_challenge,
    sign_server_challenge_bound, verify_auth, verify_auth_bound, verify_server_challenge,
    verify_server_challenge_bound,
};
pub use blobs::{
    BlobSpan, decode_ack_blobs, decode_blob_spans, decode_missing_blobs, encode_ack_blobs,
    encode_blob_spans, encode_missing_blobs,
};
pub use capabilities::{Capabilities, NegotiatedCaps, PROTOCOL_VERSION, RESP_DICT_SSE_V1};
pub use config::{
    BillingMode, EdgeConfig, EdgeHubConfig, EdgeRole, NodeUpgradeConfig, OriginConfig,
    OriginEndpointConfig, OriginRoute, OriginTransportMode, PanelConfig, PanelStandaloneConfig,
    edge_config_schema_json, origin_config_schema_json, panel_config_schema_json,
};
pub use control::{
    AnomalyEventPayload, KeyOverrideRule, LiveTraceSample, MetricRollupPayload, NodeRole,
    NodeStatus, NodeToPanelMsg, OverrideMode, PanelToNodeMsg, RegisterNodeRequest,
    RegisterNodeResponse, RuntimeNodeStats, RuntimePolicySnapshot, SixStageTimings, TcpConnCard,
    UpgradePhase, UpgradeStatusPayload, compare_semver, is_valid_release_repo,
    is_valid_release_source, is_valid_release_version,
};
pub use headers::{
    RespEncoding, RespPref, RetryReason, VgEncoding, compute_sha256, decode_sha256_hex,
    encode_sha256_hex, extract_query_api_key, strip_vg_headers, tenant_scope_from_headers,
    tenant_scope_from_request,
};
pub use tunnel::{
    CompactHeader, ControlFrame, HasBlobsHttpReq, HasBlobsHttpResp, HeaderDictDecoder,
    HeaderDictEncoder, HeaderDictInsert, ORIGIN_LINK_ALPN, ORIGIN_LINK_H2_CONTROL_PATH,
    ORIGIN_LINK_HAS_BLOBS_PATH, TunnelRequestHead, TunnelResponseHead, TunnelVgMeta,
    decode_payload, encode_framed,
};

#[derive(Debug, Error)]
pub enum ProtoError {
    #[error("unsupported VeloGate content-encoding: {0}")]
    UnsupportedVgEncoding(String),

    #[error("invalid header value for {name}: {reason}")]
    InvalidHeader { name: &'static str, reason: String },

    #[error("authentication failed: {0}")]
    AuthFailed(String),

    #[error("invalid blob specification: {0}")]
    InvalidBlobSpec(String),

    #[error("config error: {0}")]
    Config(String),
}
