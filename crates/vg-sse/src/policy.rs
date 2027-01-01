use std::collections::HashSet;

use globset::{Glob, GlobSet, GlobSetBuilder};
use http::HeaderMap;
use vg_proto::config::ReturnPolicyConfig;
use vg_proto::{BillingMode, RespEncoding, RespPref, compute_sha256, decode_sha256_hex};

use crate::SseError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeReturnAction {
    /// Stream response bytes directly to Nginx/Client without decompression.
    Passthrough,
    /// Origin sends `zstd:1` (optionally with `sse-v1` dict) and Edge stream-decompresses to plaintext.
    StreamDecompressZstd,
    /// Bidirectional billing + Gzip-only client: Origin sends `zstd:1;dict=sse-v1` (~6x IN savings)
    /// and Edge stream-transcodes into `gzip` (`Z_SYNC_FLUSH`) for client OUT savings.
    StreamTranscodeZstdToGzip { level: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReturnDecision {
    pub resp_pref: RespPref,
    pub edge_action: EdgeReturnAction,
    pub kill_switched: bool,
}

/// Evaluates API Key kill-switches, independent `zstd`/`br`/`gzip` UA whitelists,
/// `Accept-Encoding`, `billing_mode`, SSE micro-batching params, and static response dicts.
pub struct ReturnPolicyEngine {
    gzip_ua_matcher: GlobSet,
    br_ua_matcher: GlobSet,
    zstd_ua_matcher: GlobSet,
    kill_switch_hashes: HashSet<[u8; 32]>,
    gzip_level: u32,
    br_level: u32,
    sse_batch_max_delay_ms: u32,
    sse_batch_max_bytes: usize,
    sse_keepalive_min_interval_secs: u64,
    resp_dict_id: Option<String>,
}

fn compile_globset(patterns: &[String]) -> Result<GlobSet, SseError> {
    let mut builder = GlobSetBuilder::new();
    for pat in patterns {
        let lower = pat.trim().to_ascii_lowercase();
        if lower.is_empty() {
            continue;
        }
        let glob = Glob::new(&lower)
            .map_err(|e| SseError::Policy(format!("invalid UA glob '{pat}': {e}")))?;
        builder.add(glob);
    }
    builder
        .build()
        .map_err(|e| SseError::Policy(format!("failed to compile UA globset: {e}")))
}

impl ReturnPolicyEngine {
    pub fn from_config(cfg: &ReturnPolicyConfig) -> Result<Self, SseError> {
        let gzip_ua_matcher = compile_globset(&cfg.gzip_ua_whitelist)?;
        let br_ua_matcher = compile_globset(&cfg.br_ua_whitelist)?;
        let zstd_ua_matcher = compile_globset(&cfg.zstd_ua_whitelist)?;

        let mut kill_switch_hashes = HashSet::new();
        for entry in &cfg.kill_switch_keys {
            let trimmed = entry.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(hex_part) = trimmed.strip_prefix("sha256:") {
                let hash = decode_sha256_hex(hex_part)
                    .map_err(|e| SseError::Policy(format!("invalid kill_switch sha256: {e}")))?;
                kill_switch_hashes.insert(hash);
            } else {
                let bare = trimmed
                    .strip_prefix("Bearer ")
                    .or_else(|| trimmed.strip_prefix("bearer "))
                    .unwrap_or(trimmed);
                kill_switch_hashes.insert(compute_sha256(bare.as_bytes()));
                kill_switch_hashes.insert(compute_sha256(trimmed.as_bytes()));
            }
        }

        Ok(Self {
            gzip_ua_matcher,
            br_ua_matcher,
            zstd_ua_matcher,
            kill_switch_hashes,
            gzip_level: cfg.gzip_level.clamp(1, 9),
            br_level: cfg.br_level.clamp(1, 11),
            sse_batch_max_delay_ms: cfg.sse_batch_max_delay_ms,
            sse_batch_max_bytes: cfg.sse_batch_max_bytes.max(256),
            sse_keepalive_min_interval_secs: cfg.sse_keepalive_min_interval_secs,
            resp_dict_id: cfg.resp_dict_id.clone().filter(|s| !s.trim().is_empty()),
        })
    }

    pub fn sse_keepalive_min_interval_secs(&self) -> u64 {
        self.sse_keepalive_min_interval_secs
    }

    pub fn is_key_kill_switched(&self, headers: &HeaderMap) -> bool {
        if self.kill_switch_hashes.is_empty() {
            return false;
        }
        for header_name in [
            http::header::AUTHORIZATION.as_str(),
            "x-api-key",
            "x-goog-api-key",
        ] {
            if let Some(val) = headers.get(header_name)
                && let Ok(s) = val.to_str()
            {
                let trimmed = s.trim();
                if self
                    .kill_switch_hashes
                    .contains(&compute_sha256(trimmed.as_bytes()))
                {
                    return true;
                }
                if let Some(token) = trimmed
                    .strip_prefix("Bearer ")
                    .or_else(|| trimmed.strip_prefix("bearer "))
                    && self
                        .kill_switch_hashes
                        .contains(&compute_sha256(token.trim().as_bytes()))
                {
                    return true;
                }
            }
        }
        false
    }

    pub fn decide(&self, billing_mode: BillingMode, req_headers: &HeaderMap) -> ReturnDecision {
        self.decide_with_caps(billing_mode, req_headers, &[], false)
    }

    pub fn decide_with_caps(
        &self,
        billing_mode: BillingMode,
        req_headers: &HeaderMap,
        origin_resp_dicts: &[String],
        origin_sse_microbatch: bool,
    ) -> ReturnDecision {
        let batch_param = if origin_sse_microbatch && self.sse_batch_max_delay_ms > 0 {
            Some((self.sse_batch_max_delay_ms, self.sse_batch_max_bytes))
        } else {
            None
        };
        let keepalive_param = if origin_sse_microbatch && self.sse_keepalive_min_interval_secs > 0 {
            Some(self.sse_keepalive_min_interval_secs)
        } else {
            None
        };

        let negotiated_dict = self.resp_dict_id.as_ref().and_then(|wanted| {
            if origin_resp_dicts.iter().any(|d| d == wanted) {
                Some(wanted.clone())
            } else {
                None
            }
        });

        let make_plaintext_decision = |kill_switched: bool| match billing_mode {
            BillingMode::OutOnly => ReturnDecision {
                resp_pref: RespPref {
                    encoding: RespEncoding::Raw,
                    dict: None,
                    batch: batch_param,
                    keepalive_secs: keepalive_param,
                    compact_ack: false,
                },
                edge_action: EdgeReturnAction::Passthrough,
                kill_switched,
            },
            BillingMode::Bidirectional => ReturnDecision {
                resp_pref: RespPref {
                    encoding: RespEncoding::Zstd(1),
                    dict: negotiated_dict.clone(),
                    batch: batch_param,
                    keepalive_secs: keepalive_param,
                    compact_ack: false,
                },
                edge_action: EdgeReturnAction::StreamDecompressZstd,
                kill_switched,
            },
        };

        if self.is_key_kill_switched(req_headers) {
            return make_plaintext_decision(true);
        }

        let ua_lower = req_headers
            .get(http::header::USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();

        // Priority 1: Independent verified streaming Zstd UA whitelist
        if !ua_lower.is_empty()
            && self.zstd_ua_matcher.is_match(&ua_lower)
            && header_accepts_alg(req_headers, "zstd")
        {
            return ReturnDecision {
                resp_pref: RespPref {
                    encoding: RespEncoding::Zstd(1),
                    dict: None,
                    batch: batch_param,
                    keepalive_secs: keepalive_param,
                    compact_ack: false,
                },
                edge_action: EdgeReturnAction::Passthrough,
                kill_switched: false,
            };
        }

        // Priority 2: Independent verified streaming Brotli UA whitelist
        if !ua_lower.is_empty()
            && self.br_ua_matcher.is_match(&ua_lower)
            && header_accepts_alg(req_headers, "br")
        {
            return ReturnDecision {
                resp_pref: RespPref {
                    encoding: RespEncoding::Br(self.br_level),
                    dict: None,
                    batch: batch_param,
                    keepalive_secs: keepalive_param,
                    compact_ack: false,
                },
                edge_action: EdgeReturnAction::Passthrough,
                kill_switched: false,
            };
        }

        // Priority 3: Safe baseline Gzip level 1 + Z_SYNC_FLUSH UA whitelist.
        // Under bidirectional billing with an agreed static SSE dict (`sse-v1`), fetch `zstd(sse-v1)`
        // from Origin (~6x IN savings) and stream-transcode to `gzip` on Edge for client OUT savings.
        if !ua_lower.is_empty()
            && self.gzip_ua_matcher.is_match(&ua_lower)
            && header_accepts_alg(req_headers, "gzip")
        {
            if billing_mode == BillingMode::Bidirectional && negotiated_dict.is_some() {
                return ReturnDecision {
                    resp_pref: RespPref {
                        encoding: RespEncoding::Zstd(1),
                        dict: negotiated_dict,
                        batch: batch_param,
                        keepalive_secs: keepalive_param,
                        compact_ack: false,
                    },
                    edge_action: EdgeReturnAction::StreamTranscodeZstdToGzip {
                        level: self.gzip_level,
                    },
                    kill_switched: false,
                };
            }
            return ReturnDecision {
                resp_pref: RespPref {
                    encoding: RespEncoding::Gzip(self.gzip_level),
                    dict: None,
                    batch: batch_param,
                    keepalive_secs: keepalive_param,
                    compact_ack: false,
                },
                edge_action: EdgeReturnAction::Passthrough,
                kill_switched: false,
            };
        }

        make_plaintext_decision(false)
    }
}

fn header_accepts_alg(headers: &HeaderMap, target: &str) -> bool {
    for val in headers.get_all(http::header::ACCEPT_ENCODING) {
        let Ok(s) = val.to_str() else {
            continue;
        };
        for item in s.split(',') {
            let mut parts = item.split(';').map(str::trim);
            let Some(alg) = parts.next() else {
                continue;
            };
            if alg.eq_ignore_ascii_case(target) {
                let disabled = parts.any(|p| {
                    p.strip_prefix("q=")
                        .and_then(|q| q.parse::<f32>().ok())
                        .is_some_and(|q| q <= 0.0)
                });
                if !disabled {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;

    #[test]
    fn billing_matrix_kill_switch_and_m3_whitelists() {
        let cfg = ReturnPolicyConfig {
            kill_switch_keys: vec!["sk-broken-relay".into()],
            br_ua_whitelist: vec!["*verified-br-sdk*".into()],
            sse_batch_max_delay_ms: 15,
            sse_batch_max_bytes: 1536,
            ..Default::default()
        };
        let engine = ReturnPolicyEngine::from_config(&cfg).unwrap();
        let dicts = vec!["sse-v1".to_string()];

        // Whitelisted Gzip UA + Accept-Encoding: gzip -> gzip:1 + batch
        let mut h = HeaderMap::new();
        h.insert(
            http::header::USER_AGENT,
            HeaderValue::from_static("claude-cli/2.1"),
        );
        h.insert(
            http::header::ACCEPT_ENCODING,
            HeaderValue::from_static("gzip, br"),
        );
        h.insert(
            http::header::AUTHORIZATION,
            HeaderValue::from_static("Bearer sk-good"),
        );

        let d_out = engine.decide_with_caps(BillingMode::OutOnly, &h, &dicts, true);
        assert_eq!(d_out.resp_pref.encoding, RespEncoding::Gzip(1));
        assert_eq!(d_out.resp_pref.batch, Some((15, 1536)));
        assert_eq!(d_out.edge_action, EdgeReturnAction::Passthrough);

        // Same Gzip client on Bidirectional billing + sse-v1 dict -> zstd(sse-v1) transcode to gzip
        let d_bi_gz = engine.decide_with_caps(BillingMode::Bidirectional, &h, &dicts, true);
        assert_eq!(d_bi_gz.resp_pref.encoding, RespEncoding::Zstd(1));
        assert_eq!(d_bi_gz.resp_pref.dict.as_deref(), Some("sse-v1"));
        assert_eq!(d_bi_gz.resp_pref.batch, Some((15, 1536)));
        assert_eq!(
            d_bi_gz.edge_action,
            EdgeReturnAction::StreamTranscodeZstdToGzip { level: 1 }
        );

        // Verified Brotli UA -> br:4 (zero-CPU passthrough on both OutOnly & Bidirectional)
        h.insert(
            http::header::USER_AGENT,
            HeaderValue::from_static("verified-br-sdk/3.0"),
        );
        let d_br = engine.decide_with_caps(BillingMode::OutOnly, &h, &dicts, true);
        assert_eq!(d_br.resp_pref.encoding, RespEncoding::Br(4));

        // Kill-switched key overrides even Brotli whitelist -> bidirectional uses zstd:1;dict=sse-v1
        h.insert(
            http::header::AUTHORIZATION,
            HeaderValue::from_static("Bearer sk-broken-relay"),
        );
        let d_ks_bi = engine.decide_with_caps(BillingMode::Bidirectional, &h, &dicts, true);
        assert!(d_ks_bi.kill_switched);
        assert_eq!(d_ks_bi.resp_pref.encoding, RespEncoding::Zstd(1));
        assert_eq!(d_ks_bi.resp_pref.dict.as_deref(), Some("sse-v1"));
        assert_eq!(d_ks_bi.edge_action, EdgeReturnAction::StreamDecompressZstd);
    }
}
