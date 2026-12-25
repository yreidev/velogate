pub mod auth;
pub mod blobs;
pub mod capabilities;
pub mod config;
pub mod control;
pub mod headers;

use thiserror::Error;

pub use auth::{sign_auth, verify_auth};
pub use blobs::{
    BlobSpan, decode_ack_blobs, decode_blob_spans, decode_missing_blobs, encode_ack_blobs,
    encode_blob_spans, encode_missing_blobs,
};
pub use capabilities::{Capabilities, NegotiatedCaps, PROTOCOL_VERSION};
pub use config::{
    BillingMode, EdgeConfig, EdgeHubConfig, EdgeRole, OriginConfig, OriginRoute, PanelConfig,
    PanelStandaloneConfig,
};
pub use control::{
    AnomalyEventPayload, KeyOverrideRule, LiveTraceSample, MetricRollupPayload, NodeRole,
    NodeStatus, NodeToPanelMsg, OverrideMode, PanelToNodeMsg, RegisterNodeRequest,
    RegisterNodeResponse, RuntimeNodeStats, RuntimePolicySnapshot, SixStageTimings, TcpConnCard,
};
pub use headers::{
    RespEncoding, RespPref, RetryReason, VgEncoding, compute_sha256, decode_sha256_hex,
    encode_sha256_hex, strip_vg_headers, tenant_scope_from_headers,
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
