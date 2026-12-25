use std::time::{SystemTime, UNIX_EPOCH};

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;

use crate::ProtoError;

type HmacSha256 = Hmac<Sha256>;

pub const DEFAULT_AUTH_MAX_SKEW_SECS: u64 = 120;

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn compute_mac(secret: &str, ts: u64, node_id: &str, req_id: &str) -> [u8; 32] {
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts keys of any length");
    mac.update(b"v1\n");
    mac.update(ts.to_string().as_bytes());
    mac.update(b"\n");
    mac.update(node_id.as_bytes());
    mac.update(b"\n");
    mac.update(req_id.as_bytes());
    let bytes = mac.finalize().into_bytes();
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    out
}

/// Produce `X-VG-Auth` header value: `v1:<ts>:<hex_hmac_sha256>`.
pub fn sign_auth(secret: &str, node_id: &str, req_id: &str, ts_unix_secs: u64) -> String {
    let mac = compute_mac(secret, ts_unix_secs, node_id, req_id);
    format!("v1:{ts_unix_secs}:{}", hex::encode(mac))
}

/// Verify `X-VG-Auth` header value with replay window check and constant-time MAC compare.
pub fn verify_auth(
    secret: &str,
    node_id: &str,
    req_id: &str,
    header_val: &str,
    now_secs: u64,
    max_skew_secs: u64,
) -> Result<(), ProtoError> {
    let mut parts = header_val.trim().splitn(3, ':');
    let ver = parts
        .next()
        .ok_or_else(|| ProtoError::AuthFailed("missing version".into()))?;
    if ver != "v1" {
        return Err(ProtoError::AuthFailed(format!("unsupported version {ver}")));
    }
    let ts_str = parts
        .next()
        .ok_or_else(|| ProtoError::AuthFailed("missing timestamp".into()))?;
    let sig_hex = parts
        .next()
        .ok_or_else(|| ProtoError::AuthFailed("missing signature".into()))?;

    let ts = ts_str
        .parse::<u64>()
        .map_err(|_| ProtoError::AuthFailed("invalid timestamp".into()))?;
    if ts.abs_diff(now_secs) > max_skew_secs {
        return Err(ProtoError::AuthFailed(
            "timestamp outside skew window".into(),
        ));
    }

    let mut provided = [0u8; 32];
    if sig_hex.len() != 64 || hex::decode_to_slice(sig_hex, &mut provided).is_err() {
        return Err(ProtoError::AuthFailed("malformed signature hex".into()));
    }

    let expected = compute_mac(secret, ts, node_id, req_id);
    if !bool::from(provided.ct_eq(&expected)) {
        return Err(ProtoError::AuthFailed("signature mismatch".into()));
    }
    Ok(())
}

/// Compute mutual-authentication challenge response proving Origin possesses `shared_secret`.
pub fn sign_server_challenge(
    secret: &str,
    node_id: &str,
    req_id: &str,
    client_nonce: &[u8; 16],
) -> [u8; 32] {
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts keys of any length");
    mac.update(b"vg-quic-server-v2\n");
    mac.update(node_id.as_bytes());
    mac.update(b"\n");
    mac.update(req_id.as_bytes());
    mac.update(b"\n");
    mac.update(client_nonce);
    let bytes = mac.finalize().into_bytes();
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    out
}

/// Constant-time verification of Origin's `AuthOkV2` challenge signature on Edge.
pub fn verify_server_challenge(
    secret: &str,
    node_id: &str,
    req_id: &str,
    client_nonce: &[u8; 16],
    provided: &[u8; 32],
) -> Result<(), ProtoError> {
    let expected = sign_server_challenge(secret, node_id, req_id, client_nonce);
    if !bool::from(provided.ct_eq(&expected)) {
        return Err(ProtoError::AuthFailed(
            "origin mutual-auth server signature mismatch".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_and_verify_roundtrip() {
        let sig = sign_auth("super-secret", "edge-01", "01JABC", 1_700_000_000);
        assert!(
            verify_auth(
                "super-secret",
                "edge-01",
                "01JABC",
                &sig,
                1_700_000_030,
                120
            )
            .is_ok()
        );
        assert!(
            verify_auth(
                "wrong-secret",
                "edge-01",
                "01JABC",
                &sig,
                1_700_000_030,
                120
            )
            .is_err()
        );
        assert!(
            verify_auth(
                "super-secret",
                "edge-02",
                "01JABC",
                &sig,
                1_700_000_030,
                120
            )
            .is_err()
        );
        assert!(
            verify_auth(
                "super-secret",
                "edge-01",
                "01JABC",
                &sig,
                1_700_000_500,
                120
            )
            .is_err()
        );
    }

    #[test]
    fn server_challenge_roundtrip_and_tamper_rejection() {
        let nonce = [0x42u8; 16];
        let sig = sign_server_challenge("shared-sec", "edge-01", "req-1", &nonce);
        assert!(verify_server_challenge("shared-sec", "edge-01", "req-1", &nonce, &sig).is_ok());
        assert!(verify_server_challenge("wrong-sec", "edge-01", "req-1", &nonce, &sig).is_err());
        let bad_nonce = [0x43u8; 16];
        assert!(
            verify_server_challenge("shared-sec", "edge-01", "req-1", &bad_nonce, &sig).is_err()
        );
    }
}
