#![allow(clippy::unwrap_used)]

use proptest::prelude::*;
use vg_proto::{
    BlobSpan, ControlFrame, HeaderDictDecoder, HeaderDictEncoder, RespPref, TunnelRequestHead,
    TunnelResponseHead, VgEncoding, compute_sha256, decode_ack_blobs, decode_blob_spans,
    decode_missing_blobs, decode_payload, decode_sha256_hex, edge_config_schema_json,
    encode_blob_spans, origin_config_schema_json, panel_config_schema_json, sign_auth, verify_auth,
};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// Valid sorted non-overlapping `BlobSpan` lists roundtrip losslessly across text & compact forms.
    #[test]
    fn prop_blob_spans_roundtrip(
        gaps_and_lens in proptest::collection::vec((0usize..4096, 1usize..65536, any::<[u8; 32]>()), 0..24),
    ) {
        let mut offset = 0usize;
        let mut spans = Vec::with_capacity(gaps_and_lens.len());
        for (gap, len, sha256) in gaps_and_lens {
            offset = offset.saturating_add(gap);
            spans.push(BlobSpan { offset, len, sha256 });
            offset = offset.saturating_add(len);
        }
        let encoded = encode_blob_spans(&spans).unwrap();
        let decoded = decode_blob_spans(&encoded).unwrap();
        prop_assert_eq!(decoded, spans);
    }

    /// Wire header parsers must never panic on arbitrary untrusted UTF-8 strings.
    #[test]
    fn prop_header_parsers_never_panic(raw in ".*") {
        let _ = VgEncoding::parse_header_value(&raw);
        let _ = RespPref::parse(&raw);
        let _ = decode_blob_spans(&raw);
        let _ = decode_ack_blobs(&raw);
        let _ = decode_missing_blobs(&raw);
        let _ = decode_sha256_hex(&raw);
        let _ = verify_auth("prop-secret", "node-a", "req-1", &raw, 1_700_000_000, 120);
    }

    /// HMAC-SHA256 request authentication roundtrips and rejects single-character tampering.
    #[test]
    fn prop_hmac_auth_roundtrip_and_tamper_rejection(
        secret in "[a-zA-Z0-9_-]{8,64}",
        node_id in "[a-z0-9_-]{1,24}",
        req_id in "[A-Z0-9]{4,26}",
        ts in 1_600_000_000u64..1_900_000_000u64,
    ) {
        let token = sign_auth(&secret, &node_id, &req_id, ts);
        prop_assert!(verify_auth(&secret, &node_id, &req_id, &token, ts, 120).is_ok());

        // Tamper the last hex character of the signature -> must fail verification.
        let mut tampered = token.into_bytes();
        let last = tampered.last_mut().unwrap();
        *last = if *last == b'a' { b'b' } else { b'a' };
        let tampered_str = String::from_utf8(tampered).unwrap();
        prop_assert!(verify_auth(&secret, &node_id, &req_id, &tampered_str, ts, 120).is_err());
    }

    /// Dynamic tunnel header dictionary compresses and restores arbitrary header batches losslessly.
    #[test]
    fn prop_header_dict_roundtrip(
        batches in proptest::collection::vec(
            proptest::collection::vec(
                (
                    prop_oneof![
                        Just("authorization".to_string()),
                        Just("user-agent".to_string()),
                        Just("content-type".to_string()),
                        Just("x-custom-hdr".to_string()),
                    ],
                    proptest::collection::vec(32u8..126u8, 1..96),
                ),
                0..10
            ),
            1..5
        )
    ) {
        let mut enc = HeaderDictEncoder::new(64);
        let mut dec = HeaderDictDecoder::new();
        for batch in batches {
            let (updates, compact) = enc.encode_headers(&batch);
            let restored = dec.apply_and_decode(&updates, &compact).unwrap();
            prop_assert_eq!(restored, batch);
        }
    }

    /// Binary postcard frame decoders must never panic on arbitrary byte sequences.
    #[test]
    fn prop_tunnel_frame_decoders_never_panic(raw in proptest::collection::vec(any::<u8>(), 0..2048)) {
        let _ = decode_payload::<ControlFrame>(&raw);
        let _ = decode_payload::<TunnelRequestHead>(&raw);
        let _ = decode_payload::<TunnelResponseHead>(&raw);
        let _ = compute_sha256(&raw);
    }
}

#[test]
fn config_json_schemas_are_valid_and_complete() {
    for (name, raw, required_keys) in [
        (
            "edge",
            edge_config_schema_json().unwrap(),
            vec!["node", "listen", "origin", "limits"],
        ),
        (
            "origin",
            origin_config_schema_json().unwrap(),
            vec!["node", "origin", "panel"],
        ),
        (
            "panel",
            panel_config_schema_json().unwrap(),
            vec!["data_dir", "panel"],
        ),
    ] {
        let val: serde_json::Value = serde_json::from_str(&raw)
            .unwrap_or_else(|e| panic!("{name} schema invalid JSON: {e}"));
        let props = val["properties"]
            .as_object()
            .unwrap_or_else(|| panic!("{name} schema missing top-level properties"));
        for key in required_keys {
            assert!(
                props.contains_key(key),
                "{name} schema missing property '{key}'"
            );
        }
    }
}
