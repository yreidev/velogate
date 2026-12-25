use std::collections::HashSet;

use globset::{Glob, GlobSet, GlobSetBuilder};
use http::HeaderMap;
use vg_proto::config::ReturnPolicyConfig;
use vg_proto::{BillingMode, RespPref, compute_sha256, decode_sha256_hex};

use crate::SseError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeReturnAction {
    /// Stream response bytes directly to Nginx/Client without decompression.
    Passthrough,
    /// Origin sends `zstd:1` (bidirectional line) and Edge stream-decompresses to plaintext.
    StreamDecompressZstd,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReturnDecision {
    pub resp_pref: RespPref,
    pub edge_action: EdgeReturnAction,
    pub kill_switched: bool,
}

/// Evaluates API Key kill-switches, UA whitelist, `Accept-Encoding`, and `billing_mode`.
pub struct ReturnPolicyEngine {
    gzip_ua_matcher: GlobSet,
    kill_switch_hashes: HashSet<[u8; 32]>,
    gzip_level: u32,
}

impl ReturnPolicyEngine {
    pub fn from_config(cfg: &ReturnPolicyConfig) -> Result<Self, SseError> {
        let mut builder = GlobSetBuilder::new();
        for pat in &cfg.gzip_ua_whitelist {
            let lower = pat.trim().to_ascii_lowercase();
            if lower.is_empty() {
                continue;
            }
            let glob = Glob::new(&lower)
                .map_err(|e| SseError::Policy(format!("invalid UA glob '{pat}': {e}")))?;
            builder.add(glob);
        }
        let gzip_ua_matcher = builder
            .build()
            .map_err(|e| SseError::Policy(format!("failed to compile UA globset: {e}")))?;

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
            kill_switch_hashes,
            gzip_level: cfg.gzip_level.clamp(1, 9),
        })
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
        if self.is_key_kill_switched(req_headers) {
            return match billing_mode {
                BillingMode::OutOnly => ReturnDecision {
                    resp_pref: RespPref::raw(),
                    edge_action: EdgeReturnAction::Passthrough,
                    kill_switched: true,
                },
                BillingMode::Bidirectional => ReturnDecision {
                    resp_pref: RespPref::zstd(1),
                    edge_action: EdgeReturnAction::StreamDecompressZstd,
                    kill_switched: true,
                },
            };
        }

        let client_accepts_gzip = header_accepts_gzip(req_headers);
        let ua_whitelisted = req_headers
            .get(http::header::USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .map(|ua| self.gzip_ua_matcher.is_match(ua.to_ascii_lowercase()))
            .unwrap_or(false);

        if client_accepts_gzip && ua_whitelisted {
            ReturnDecision {
                resp_pref: RespPref::gzip(self.gzip_level),
                edge_action: EdgeReturnAction::Passthrough,
                kill_switched: false,
            }
        } else {
            match billing_mode {
                BillingMode::OutOnly => ReturnDecision {
                    resp_pref: RespPref::raw(),
                    edge_action: EdgeReturnAction::Passthrough,
                    kill_switched: false,
                },
                BillingMode::Bidirectional => ReturnDecision {
                    resp_pref: RespPref::zstd(1),
                    edge_action: EdgeReturnAction::StreamDecompressZstd,
                    kill_switched: false,
                },
            }
        }
    }
}

fn header_accepts_gzip(headers: &HeaderMap) -> bool {
    for val in headers.get_all(http::header::ACCEPT_ENCODING) {
        let Ok(s) = val.to_str() else {
            continue;
        };
        for item in s.split(',') {
            let mut parts = item.split(';').map(str::trim);
            let Some(alg) = parts.next() else {
                continue;
            };
            if alg.eq_ignore_ascii_case("gzip") {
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
    use vg_proto::RespEncoding;

    #[test]
    fn billing_matrix_and_kill_switch() {
        let cfg = ReturnPolicyConfig {
            kill_switch_keys: vec!["sk-broken-relay".into()],
            ..Default::default()
        };
        let engine = ReturnPolicyEngine::from_config(&cfg).unwrap();

        // Whitelisted UA + Accept-Encoding: gzip -> Origin pre-compresses gzip:1, Edge passthrough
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

        let d_out = engine.decide(BillingMode::OutOnly, &h);
        assert_eq!(d_out.resp_pref.encoding, RespEncoding::Gzip(1));
        assert_eq!(d_out.edge_action, EdgeReturnAction::Passthrough);

        // Kill-switched key overrides whitelisted UA -> plaintext to client
        h.insert(
            http::header::AUTHORIZATION,
            HeaderValue::from_static("Bearer sk-broken-relay"),
        );
        let d_ks_out = engine.decide(BillingMode::OutOnly, &h);
        assert!(d_ks_out.kill_switched);
        assert_eq!(d_ks_out.resp_pref.encoding, RespEncoding::Raw);
        assert_eq!(d_ks_out.edge_action, EdgeReturnAction::Passthrough);

        let d_ks_bi = engine.decide(BillingMode::Bidirectional, &h);
        assert!(d_ks_bi.kill_switched);
        assert_eq!(d_ks_bi.resp_pref.encoding, RespEncoding::Zstd(1));
        assert_eq!(d_ks_bi.edge_action, EdgeReturnAction::StreamDecompressZstd);
    }
}
