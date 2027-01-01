use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::headers::VgEncoding;

pub const PROTOCOL_VERSION: u32 = 1;
pub const CAPABILITIES_PATH: &str = "/__vg/capabilities";

pub const FEAT_BLOB_DEDUP: &str = "blob_dedup";
pub const FEAT_NEW_BLOBS_ALIGN: &str = "new_blobs_align";
pub const FEAT_ACK_BASE: &str = "ack_base";
pub const FEAT_EARLY_HINTS_ACK: &str = "early_hints_ack";
pub const FEAT_MISSING_BLOB_RETRY: &str = "missing_blob_retry";
pub const FEAT_FASTCDC: &str = "fastcdc";
pub const FEAT_SSE_MICROBATCH: &str = "sse_microbatch";
pub const FEAT_ORIGIN_LINK: &str = "origin_link";
pub const FEAT_RESP_DICT: &str = "resp_dict";
pub const FEAT_COMPACT_CHUNK_ACK: &str = "compact_chunk_ack";
pub const RESP_DICT_SSE_V1: &str = "sse-v1";

/// Payload returned by Origin at `GET /__vg/capabilities`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    pub protocol_version: u32,
    pub encodings: Vec<String>,
    pub features: Vec<String>,
    #[serde(default)]
    pub resp_dicts: Vec<String>,
    pub max_decompressed_bytes: usize,
}

impl Capabilities {
    pub fn default_m1_origin(max_decompressed_bytes: usize) -> Self {
        Self::default_origin(max_decompressed_bytes)
    }

    pub fn default_origin(max_decompressed_bytes: usize) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION,
            encodings: VgEncoding::ALL
                .iter()
                .map(|e| e.as_str().to_string())
                .collect(),
            features: vec![
                FEAT_BLOB_DEDUP.to_string(),
                FEAT_NEW_BLOBS_ALIGN.to_string(),
                FEAT_ACK_BASE.to_string(),
                FEAT_MISSING_BLOB_RETRY.to_string(),
                FEAT_FASTCDC.to_string(),
                FEAT_SSE_MICROBATCH.to_string(),
                FEAT_ORIGIN_LINK.to_string(),
                FEAT_RESP_DICT.to_string(),
                FEAT_COMPACT_CHUNK_ACK.to_string(),
            ],
            resp_dicts: vec![RESP_DICT_SSE_V1.to_string()],
            max_decompressed_bytes,
        }
    }

    pub fn has_feature(&self, feat: &str) -> bool {
        self.features.iter().any(|f| f == feat)
    }

    pub fn supports_encoding(&self, enc: VgEncoding) -> bool {
        self.encodings.iter().any(|e| e == enc.as_str())
    }
}

/// Active negotiated feature intersection between Edge and a specific Origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NegotiatedCaps {
    pub protocol_compatible: bool,
    pub encodings: HashSet<VgEncoding>,
    pub blob_dedup: bool,
    pub new_blobs_align: bool,
    pub ack_base: bool,
    pub early_hints_ack: bool,
    pub missing_blob_retry: bool,
    pub fastcdc: bool,
    pub sse_microbatch: bool,
    pub origin_link: bool,
    pub compact_chunk_ack: bool,
    pub resp_dicts: Vec<String>,
    pub max_decompressed_bytes: usize,
}

impl NegotiatedCaps {
    pub fn passthrough_only() -> Self {
        Self {
            protocol_compatible: false,
            encodings: HashSet::new(),
            blob_dedup: false,
            new_blobs_align: false,
            ack_base: false,
            early_hints_ack: false,
            missing_blob_retry: false,
            fastcdc: false,
            sse_microbatch: false,
            origin_link: false,
            compact_chunk_ack: false,
            resp_dicts: Vec::new(),
            max_decompressed_bytes: 0,
        }
    }

    pub fn from_origin(origin: &Capabilities) -> Self {
        if origin.protocol_version != PROTOCOL_VERSION {
            return Self::passthrough_only();
        }
        let mut encodings = HashSet::new();
        for raw in &origin.encodings {
            if let Ok(Some(enc)) = VgEncoding::parse_header_value(raw) {
                encodings.insert(enc);
            }
        }
        let compatible = encodings.contains(&VgEncoding::XvgZstd);
        Self {
            protocol_compatible: compatible,
            fastcdc: origin.has_feature(FEAT_FASTCDC)
                && encodings.contains(&VgEncoding::XvgCdcZstd),
            sse_microbatch: origin.has_feature(FEAT_SSE_MICROBATCH),
            origin_link: origin.has_feature(FEAT_ORIGIN_LINK),
            compact_chunk_ack: origin.has_feature(FEAT_COMPACT_CHUNK_ACK),
            resp_dicts: origin.resp_dicts.clone(),
            encodings,
            blob_dedup: origin.has_feature(FEAT_BLOB_DEDUP),
            new_blobs_align: origin.has_feature(FEAT_NEW_BLOBS_ALIGN),
            ack_base: origin.has_feature(FEAT_ACK_BASE),
            early_hints_ack: origin.has_feature(FEAT_EARLY_HINTS_ACK),
            missing_blob_retry: origin.has_feature(FEAT_MISSING_BLOB_RETRY),
            max_decompressed_bytes: origin.max_decompressed_bytes,
        }
    }

    pub fn supports_resp_dict(&self, id: &str) -> bool {
        self.resp_dicts.iter().any(|d| d == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_negotiation_roundtrip() {
        let caps = Capabilities::default_m1_origin(64 * 1024 * 1024);
        let json = serde_json::to_string(&caps).unwrap();
        let parsed: Capabilities = serde_json::from_str(&json).unwrap();
        let neg = NegotiatedCaps::from_origin(&parsed);
        assert!(neg.protocol_compatible);
        assert!(neg.blob_dedup);
        assert!(neg.new_blobs_align);
        assert!(neg.ack_base);
        assert!(!neg.early_hints_ack);
        assert!(neg.encodings.contains(&VgEncoding::XvgSkelDeltaZstd));
    }
}
