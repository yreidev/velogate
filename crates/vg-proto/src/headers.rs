use std::fmt;

use http::HeaderMap;
use sha2::{Digest, Sha256};

use crate::ProtoError;

pub const X_VG_PREFIX: &str = "x-vg-";

pub const X_VG_AUTH: &str = "x-vg-auth";
pub const X_VG_NODE_ID: &str = "x-vg-node-id";
pub const X_VG_REQ_ID: &str = "x-vg-req-id";
pub const X_VG_BODY_SHA256: &str = "x-vg-body-sha256";
pub const X_VG_SKEL_SHA256: &str = "x-vg-skel-sha256";
pub const X_VG_BASE_SHA256: &str = "x-vg-base-sha256";
pub const X_VG_BLOBS: &str = "x-vg-blobs";
pub const X_VG_NEW_BLOBS: &str = "x-vg-new-blobs";
pub const X_VG_RESP_PREF: &str = "x-vg-resp-pref";
pub const X_VG_RESP_DICT: &str = "x-vg-resp-dict";
pub const X_VG_RAW_DOWN_BYTES: &str = "x-vg-raw-down-bytes";
pub const X_VG_RETRY: &str = "x-vg-retry";
pub const X_VG_MISSING_BLOBS: &str = "x-vg-missing-blobs";
pub const X_VG_ACK_BASE: &str = "x-vg-ack-base";
pub const X_VG_ACK_BLOBS: &str = "x-vg-ack-blobs";
pub const X_VG_ACK_CHUNKS: &str = "x-vg-ack-chunks";
pub const X_VG_MISSING_CHUNKS: &str = "x-vg-missing-chunks";
/// Preserves the original downstream `Host` header across HTTP/2 `origin_link_h2` where
/// `:authority` targets the Origin server address instead of the virtual host.
pub const X_VG_ORIG_HOST: &str = "x-vg-orig-host";
/// Compact 3-byte value for `X-VG-Ack-Chunks` confirming all inline chunks were cached on Origin.
pub const X_VG_ACK_CHUNKS_ALL: &str = "all";

/// Fail-Closed custom Content-Encoding variants used between Edge and Origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VgEncoding {
    /// Whole body compressed with plain Zstd (cold start / 409 fallback).
    XvgZstd,
    /// Unstripped body compressed with Zstd Prefix Delta.
    XvgDeltaZstd,
    /// Stripped skeleton compressed with plain Zstd.
    XvgSkelZstd,
    /// Stripped skeleton compressed with Zstd Prefix Delta.
    XvgSkelDeltaZstd,
    /// Stripped skeleton without Zstd (negative-compression guard).
    XvgSkel,
    /// M3 FastCDC content-defined chunk hybrid encoding + Zstd (unstripped body).
    XvgCdcZstd,
    /// M3 Stripped skeleton + FastCDC content-defined chunk hybrid encoding + Zstd.
    XvgSkelCdcZstd,
}

impl VgEncoding {
    pub const ALL: [VgEncoding; 7] = [
        VgEncoding::XvgZstd,
        VgEncoding::XvgDeltaZstd,
        VgEncoding::XvgSkelZstd,
        VgEncoding::XvgSkelDeltaZstd,
        VgEncoding::XvgSkel,
        VgEncoding::XvgCdcZstd,
        VgEncoding::XvgSkelCdcZstd,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            VgEncoding::XvgZstd => "x-vg-zstd",
            VgEncoding::XvgDeltaZstd => "x-vg-delta+zstd",
            VgEncoding::XvgSkelZstd => "x-vg-skel+zstd",
            VgEncoding::XvgSkelDeltaZstd => "x-vg-skel+delta+zstd",
            VgEncoding::XvgSkel => "x-vg-skel",
            VgEncoding::XvgCdcZstd => "x-vg-cdc+zstd",
            VgEncoding::XvgSkelCdcZstd => "x-vg-skel+cdc+zstd",
        }
    }

    /// Parse a `Content-Encoding` header value.
    ///
    /// - Returns `Ok(None)` when the encoding is not a `x-vg-*` token (normal HTTP traffic).
    /// - Returns `Ok(Some(enc))` when it matches a known VeloGate encoding.
    /// - Returns `Err(UnsupportedVgEncoding)` for any unknown `x-vg-*` token (Fail-Closed 415).
    pub fn parse_header_value(raw: &str) -> Result<Option<Self>, ProtoError> {
        let trimmed = raw.trim();
        let lower = trimmed.to_ascii_lowercase();
        if !lower.starts_with(X_VG_PREFIX) {
            // Also catch multi-value headers containing any x-vg-* token so nothing slips through.
            if lower
                .split(',')
                .any(|part| part.trim().starts_with(X_VG_PREFIX))
            {
                return Err(ProtoError::UnsupportedVgEncoding(trimmed.to_string()));
            }
            return Ok(None);
        }
        match lower.as_str() {
            "x-vg-zstd" => Ok(Some(VgEncoding::XvgZstd)),
            "x-vg-delta+zstd" => Ok(Some(VgEncoding::XvgDeltaZstd)),
            "x-vg-skel+zstd" => Ok(Some(VgEncoding::XvgSkelZstd)),
            "x-vg-skel+delta+zstd" => Ok(Some(VgEncoding::XvgSkelDeltaZstd)),
            "x-vg-skel" => Ok(Some(VgEncoding::XvgSkel)),
            "x-vg-cdc+zstd" => Ok(Some(VgEncoding::XvgCdcZstd)),
            "x-vg-skel+cdc+zstd" => Ok(Some(VgEncoding::XvgSkelCdcZstd)),
            _ => Err(ProtoError::UnsupportedVgEncoding(trimmed.to_string())),
        }
    }

    /// Inspect ALL `Content-Encoding` header lines (RFC 9110 allows repeated lines) so a split
    /// `Content-Encoding: gzip` + `Content-Encoding: x-vg-zstd` pair cannot bypass Fail-Closed 415.
    pub fn parse_headers(headers: &HeaderMap) -> Result<Option<Self>, ProtoError> {
        let mut combined = String::new();
        for val in headers.get_all(http::header::CONTENT_ENCODING) {
            let Ok(s) = val.to_str() else {
                continue;
            };
            let trimmed = s.trim();
            if trimmed.is_empty() {
                continue;
            }
            if !combined.is_empty() {
                combined.push_str(", ");
            }
            combined.push_str(trimmed);
        }
        if combined.is_empty() {
            return Ok(None);
        }
        Self::parse_header_value(&combined)
    }

    pub const fn has_skeleton(self) -> bool {
        matches!(
            self,
            VgEncoding::XvgSkelZstd
                | VgEncoding::XvgSkelDeltaZstd
                | VgEncoding::XvgSkel
                | VgEncoding::XvgSkelCdcZstd
        )
    }

    pub const fn has_delta(self) -> bool {
        matches!(
            self,
            VgEncoding::XvgDeltaZstd | VgEncoding::XvgSkelDeltaZstd
        )
    }

    pub const fn has_cdc(self) -> bool {
        matches!(self, VgEncoding::XvgCdcZstd | VgEncoding::XvgSkelCdcZstd)
    }

    pub const fn has_zstd(self) -> bool {
        !matches!(self, VgEncoding::XvgSkel)
    }
}

impl fmt::Display for VgEncoding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryReason {
    MissingBase,
    MissingBlob,
    MissingChunk,
    HashMismatch,
}

impl RetryReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            RetryReason::MissingBase => "missing-base",
            RetryReason::MissingBlob => "missing-blob",
            RetryReason::MissingChunk => "missing-chunk",
            RetryReason::HashMismatch => "hash-mismatch",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, ProtoError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "missing-base" => Ok(RetryReason::MissingBase),
            "missing-blob" => Ok(RetryReason::MissingBlob),
            "missing-chunk" => Ok(RetryReason::MissingChunk),
            "hash-mismatch" => Ok(RetryReason::HashMismatch),
            other => Err(ProtoError::InvalidHeader {
                name: X_VG_RETRY,
                reason: format!("unknown retry reason: {other}"),
            }),
        }
    }
}

impl fmt::Display for RetryReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RespEncoding {
    Raw,
    Gzip(u32),
    Br(u32),
    Zstd(u32),
}

impl RespEncoding {
    pub fn content_encoding_header(self) -> Option<&'static str> {
        match self {
            RespEncoding::Raw => None,
            RespEncoding::Gzip(_) => Some("gzip"),
            RespEncoding::Br(_) => Some("br"),
            RespEncoding::Zstd(_) => Some("zstd"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RespPref {
    pub encoding: RespEncoding,
    pub dict: Option<String>,
    pub batch: Option<(u32, usize)>,
    /// Optional SSE keepalive comment throttling interval in seconds (`;ka=<secs>`).
    pub keepalive_secs: Option<u64>,
    /// When `true` (`;cack=1`), Origin may emit 3-byte `X-VG-Ack-Chunks: all` instead of hex list.
    pub compact_ack: bool,
}

impl Default for RespPref {
    fn default() -> Self {
        Self {
            encoding: RespEncoding::Raw,
            dict: None,
            batch: None,
            keepalive_secs: None,
            compact_ack: false,
        }
    }
}

impl RespPref {
    pub fn raw() -> Self {
        Self::default()
    }

    pub fn gzip(level: u32) -> Self {
        Self {
            encoding: RespEncoding::Gzip(level),
            dict: None,
            batch: None,
            keepalive_secs: None,
            compact_ack: false,
        }
    }

    pub fn zstd(level: u32) -> Self {
        Self {
            encoding: RespEncoding::Zstd(level),
            dict: None,
            batch: None,
            keepalive_secs: None,
            compact_ack: false,
        }
    }

    pub fn parse(raw: &str) -> Result<Self, ProtoError> {
        let mut parts = raw.split(';').map(str::trim).filter(|s| !s.is_empty());
        let first = parts.next().ok_or_else(|| ProtoError::InvalidHeader {
            name: X_VG_RESP_PREF,
            reason: "empty preference".into(),
        })?;

        let encoding = if first.eq_ignore_ascii_case("raw") {
            RespEncoding::Raw
        } else {
            let (alg, lvl_str) = first.split_once(':').unwrap_or((first, ""));
            let parse_lvl = |default_lvl: u32| -> Result<u32, ProtoError> {
                if lvl_str.is_empty() {
                    Ok(default_lvl)
                } else {
                    lvl_str
                        .parse::<u32>()
                        .map_err(|_| ProtoError::InvalidHeader {
                            name: X_VG_RESP_PREF,
                            reason: format!("invalid level in {first}"),
                        })
                }
            };
            match alg.to_ascii_lowercase().as_str() {
                "gzip" => RespEncoding::Gzip(parse_lvl(1)?.clamp(1, 9)),
                "br" => RespEncoding::Br(parse_lvl(4)?.clamp(1, 11)),
                "zstd" => RespEncoding::Zstd(parse_lvl(1)?.clamp(1, 19)),
                _ => {
                    return Err(ProtoError::InvalidHeader {
                        name: X_VG_RESP_PREF,
                        reason: format!("unknown encoding {first}"),
                    });
                }
            }
        };

        let mut dict = None;
        let mut batch = None;
        let mut keepalive_secs = None;
        let mut compact_ack = false;
        for param in parts {
            let Some((k, v)) = param.split_once('=') else {
                continue;
            };
            match k.trim().to_ascii_lowercase().as_str() {
                "dict" => {
                    let v = v.trim();
                    if !v.is_empty() {
                        dict = Some(v.to_string());
                    }
                }
                "batch" => {
                    if let Some((ms_s, bytes_s)) = v.split_once(',')
                        && let (Ok(ms), Ok(bytes)) =
                            (ms_s.trim().parse::<u32>(), bytes_s.trim().parse::<usize>())
                    {
                        batch = Some((ms, bytes));
                    }
                }
                "ka" => {
                    if let Ok(secs) = v.trim().parse::<u64>() {
                        keepalive_secs = Some(secs);
                    }
                }
                "cack" => {
                    compact_ack = v.trim() == "1" || v.trim().eq_ignore_ascii_case("true");
                }
                _ => {}
            }
        }

        Ok(Self {
            encoding,
            dict,
            batch,
            keepalive_secs,
            compact_ack,
        })
    }
}

impl fmt::Display for RespPref {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.encoding {
            RespEncoding::Raw => f.write_str("raw")?,
            RespEncoding::Gzip(l) => write!(f, "gzip:{l}")?,
            RespEncoding::Br(l) => write!(f, "br:{l}")?,
            RespEncoding::Zstd(l) => write!(f, "zstd:{l}")?,
        }
        if let Some(ref d) = self.dict {
            write!(f, ";dict={d}")?;
        }
        if let Some((ms, bytes)) = self.batch {
            write!(f, ";batch={ms},{bytes}")?;
        }
        if let Some(ka) = self.keepalive_secs
            && ka > 0
        {
            write!(f, ";ka={ka}")?;
        }
        if self.compact_ack {
            f.write_str(";cack=1")?;
        }
        Ok(())
    }
}

/// Unconditionally remove all `x-vg-*` headers (case-insensitive via `HeaderMap`).
pub fn strip_vg_headers(headers: &mut HeaderMap) {
    let keys: Vec<http::HeaderName> = headers
        .keys()
        .filter(|name| name.as_str().starts_with(X_VG_PREFIX))
        .cloned()
        .collect();
    for key in keys {
        headers.remove(&key);
    }
}

pub fn compute_sha256(data: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(data);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

pub fn encode_sha256_hex(hash: &[u8; 32]) -> String {
    hex::encode(hash)
}

pub fn decode_sha256_hex(raw: &str) -> Result<[u8; 32], ProtoError> {
    let trimmed = raw.trim();
    if trimmed.len() != 64 {
        return Err(ProtoError::InvalidHeader {
            name: X_VG_BODY_SHA256,
            reason: format!("expected 64 hex chars, got {}", trimmed.len()),
        });
    }
    let mut out = [0u8; 32];
    hex::decode_to_slice(trimmed, &mut out).map_err(|e| ProtoError::InvalidHeader {
        name: X_VG_BODY_SHA256,
        reason: e.to_string(),
    })?;
    Ok(out)
}

/// Extract API key query parameter (e.g. Google Gemini `?key=AIza...` or `?api_key=...`)
/// from a raw URI / path-and-query string without logging or mutating it.
pub fn extract_query_api_key(raw_uri: &str) -> Option<&str> {
    let query = raw_uri.split_once('?')?.1;
    let query = query.split('#').next().unwrap_or(query);
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            let key_name = k.trim();
            let val = v.trim();
            if !val.is_empty()
                && (key_name.eq_ignore_ascii_case("key")
                    || key_name.eq_ignore_ascii_case("api_key"))
            {
                return Some(val);
            }
        }
    }
    None
}

/// Derive a fixed 8-byte tenant isolation key from credential headers.
///
/// Supports OpenAI (`Authorization`), Anthropic (`x-api-key`), and Gemini (`x-goog-api-key`).
/// Never logs or stores raw credentials.
pub fn tenant_scope_from_headers(headers: &HeaderMap) -> [u8; 8] {
    let cred_bytes = headers
        .get(http::header::AUTHORIZATION)
        .or_else(|| headers.get("x-api-key"))
        .or_else(|| headers.get("x-goog-api-key"))
        .map(|v| v.as_bytes());

    let Some(bytes) = cred_bytes else {
        return [0u8; 8];
    };
    if bytes.is_empty() {
        return [0u8; 8];
    }
    let full = compute_sha256(bytes);
    let mut scope = [0u8; 8];
    scope.copy_from_slice(&full[..8]);
    scope
}

/// Derive a fixed 8-byte tenant isolation key from both headers AND URI query parameters
/// (supporting Gemini `?key=AIza...` so query-authenticated tenants stay strictly isolated).
pub fn tenant_scope_from_request(headers: &HeaderMap, raw_uri: &str) -> [u8; 8] {
    let hdr_scope = tenant_scope_from_headers(headers);
    if hdr_scope != [0u8; 8] {
        return hdr_scope;
    }
    let Some(qkey) = extract_query_api_key(raw_uri) else {
        return [0u8; 8];
    };
    let mut hasher = Sha256::new();
    hasher.update(b"qkey:");
    hasher.update(qkey.as_bytes());
    let full = hasher.finalize();
    let mut scope = [0u8; 8];
    scope.copy_from_slice(&full[..8]);
    scope
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;

    #[test]
    fn fail_closed_encoding_parsing() {
        assert_eq!(VgEncoding::parse_header_value("gzip").unwrap(), None);
        assert_eq!(VgEncoding::parse_header_value("zstd").unwrap(), None);
        assert_eq!(
            VgEncoding::parse_header_value("x-vg-skel+delta+zstd").unwrap(),
            Some(VgEncoding::XvgSkelDeltaZstd)
        );
        assert_eq!(
            VgEncoding::parse_header_value("X-VG-ZSTD").unwrap(),
            Some(VgEncoding::XvgZstd)
        );
        assert!(VgEncoding::parse_header_value("x-vg-v99-unknown").is_err());
        assert!(VgEncoding::parse_header_value("gzip, x-vg-zstd").is_err());
    }

    #[test]
    fn resp_pref_roundtrip() {
        let p = RespPref::parse("zstd:1;dict=sse-v1;batch=20,1536").unwrap();
        assert_eq!(p.encoding, RespEncoding::Zstd(1));
        assert_eq!(p.dict.as_deref(), Some("sse-v1"));
        assert_eq!(p.batch, Some((20, 1536)));
        assert_eq!(p.to_string(), "zstd:1;dict=sse-v1;batch=20,1536");

        let r = RespPref::parse("raw").unwrap();
        assert_eq!(r.encoding, RespEncoding::Raw);
        assert_eq!(r.to_string(), "raw");
    }

    #[test]
    fn strip_vg_headers_removes_all_internal_headers() {
        let mut h = HeaderMap::new();
        h.insert("x-vg-auth", HeaderValue::from_static("forged"));
        h.insert("x-vg-custom", HeaderValue::from_static("spoof"));
        h.insert("content-type", HeaderValue::from_static("application/json"));
        strip_vg_headers(&mut h);
        assert!(!h.contains_key("x-vg-auth"));
        assert!(!h.contains_key("x-vg-custom"));
        assert!(h.contains_key("content-type"));
    }

    #[test]
    fn tenant_scope_isolates_credentials() {
        let mut h1 = HeaderMap::new();
        h1.insert(
            http::header::AUTHORIZATION,
            HeaderValue::from_static("Bearer sk-aaa"),
        );
        let mut h2 = HeaderMap::new();
        h2.insert("x-api-key", HeaderValue::from_static("sk-ant-bbb"));
        let h3 = HeaderMap::new();
        assert_ne!(
            tenant_scope_from_headers(&h1),
            tenant_scope_from_headers(&h2)
        );
        assert_eq!(tenant_scope_from_headers(&h3), [0u8; 8]);

        // Gemini query-string `?key=` tenants must stay strictly isolated from each other and anon!
        let g1 = tenant_scope_from_request(
            &h3,
            "/v1beta/models/gemini:streamGenerateContent?alt=sse&key=AIzaTenantOne",
        );
        let g2 = tenant_scope_from_request(
            &h3,
            "/v1beta/models/gemini:streamGenerateContent?key=AIzaTenantTwo&alt=sse",
        );
        assert_ne!(g1, [0u8; 8]);
        assert_ne!(g2, [0u8; 8]);
        assert_ne!(g1, g2);
    }

    #[test]
    fn split_content_encoding_lines_fail_closed() {
        let mut h = HeaderMap::new();
        h.append(
            http::header::CONTENT_ENCODING,
            HeaderValue::from_static("gzip"),
        );
        h.append(
            http::header::CONTENT_ENCODING,
            HeaderValue::from_static("x-vg-zstd"),
        );
        assert!(VgEncoding::parse_headers(&h).is_err());

        let p = RespPref::parse("zstd:1;dict=sse-v1;batch=12,1536;ka=20;cack=1").unwrap();
        assert_eq!(p.keepalive_secs, Some(20));
        assert!(p.compact_ack);
        assert_eq!(
            p.to_string(),
            "zstd:1;dict=sse-v1;batch=12,1536;ka=20;cack=1"
        );
    }
}
