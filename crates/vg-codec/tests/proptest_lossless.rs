#![allow(clippy::unwrap_used)]

use std::collections::{HashMap, HashSet};

use bytes::Bytes;
use proptest::prelude::*;
use vg_codec::{
    BlobScanConfig, CdcConfig, CdcDecodeOutcome, CompressOutcome, ZstdPool, decode_cdc_packet,
    encode_cdc_packet, reassemble_body, scan_blobs, strip_blobs,
};
use vg_proto::compute_sha256;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Any arbitrary byte buffer scanned for blobs, stripped, and reassembled must be bit-exact.
    #[test]
    fn prop_blob_scan_strip_reassemble_is_bit_exact(
        prefix in proptest::collection::vec(any::<u8>(), 0..512),
        raw_blob in proptest::collection::vec(any::<u8>(), 0..48 * 1024),
        suffix in proptest::collection::vec(any::<u8>(), 0..512),
        use_data_uri in any::<bool>(),
    ) {
        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD.encode(&raw_blob);
        let mut body = Vec::with_capacity(prefix.len() + b64.len() + suffix.len() + 64);
        body.extend_from_slice(&prefix);
        if use_data_uri {
            body.extend_from_slice(br#"{"img":"data:image/png;base64,"#);
        } else {
            body.extend_from_slice(br#"{"data":""#);
        }
        body.extend_from_slice(b64.as_bytes());
        body.extend_from_slice(br#""}"#);
        body.extend_from_slice(&suffix);

        let cfg = BlobScanConfig {
            min_blob_bytes: 1024,
            bare_min_entropy: 0.0,
            data_uri_min_entropy: 0.0,
        };
        let spans = scan_blobs(&body, Some("application/json"), cfg);
        let stripped = strip_blobs(&body, &spans).unwrap();

        let fetched: Vec<_> = spans
            .iter()
            .map(|s| (*s, Bytes::copy_from_slice(&body[s.offset..s.offset + s.len])))
            .collect();
        let reassembled = reassemble_body(&stripped, &fetched, body.len() + 1024).unwrap();
        prop_assert_eq!(reassembled.as_ref(), body.as_slice());
        prop_assert_eq!(compute_sha256(&reassembled), compute_sha256(&body));
    }

    /// FastCDC hybrid chunking roundtrips any arbitrary byte payload bit-exact, both on cold
    /// start and when an arbitrary subset of chunks is already cached on Origin.
    #[test]
    fn prop_fastcdc_roundtrip_is_bit_exact(
        body in proptest::collection::vec(any::<u8>(), 0..64 * 1024),
        cache_mask in any::<u64>(),
    ) {
        let cfg = CdcConfig::clamped(4 * 1024, 8 * 1024, 16 * 1024);

        // Pass 1: cold cache (all chunks inline) -> populate simulated Origin chunk cache
        let cold_plan = encode_cdc_packet(&body, cfg, |_| false).unwrap();
        let cold_out = decode_cdc_packet(&cold_plan.packet_bytes, body.len() + 4096, |_| None).unwrap();
        let mut origin_cache: HashMap<[u8; 32], Bytes> = HashMap::new();
        match cold_out {
            CdcDecodeOutcome::Reassembled { body: restored, new_chunks } => {
                prop_assert_eq!(restored.as_ref(), body.as_slice());
                for (sha, bytes) in new_chunks {
                    origin_cache.insert(sha, bytes);
                }
            }
            CdcDecodeOutcome::MissingChunks(m) => {
                prop_assert!(false, "unexpected missing chunks on cold pass: {m:?}");
            }
        }

        // Pass 2: arbitrary subset of chunks marked ACKed on Edge -> must still restore bit-exact
        let acked: HashSet<[u8; 32]> = origin_cache
            .keys()
            .enumerate()
            .filter(|(i, _)| (cache_mask >> (*i % 64)) & 1 == 1)
            .map(|(_, k)| *k)
            .collect();

        let warm_plan = encode_cdc_packet(&body, cfg, |sha| acked.contains(sha)).unwrap();
        let warm_out = decode_cdc_packet(
            &warm_plan.packet_bytes,
            body.len() + 4096,
            |sha| origin_cache.get(sha).cloned(),
        ).unwrap();
        match warm_out {
            CdcDecodeOutcome::Reassembled { body: restored, .. } => {
                prop_assert_eq!(restored.as_ref(), body.as_slice());
            }
            CdcDecodeOutcome::MissingChunks(m) => {
                prop_assert!(false, "unexpected missing chunks on warm pass: {m:?}");
            }
        }
    }

    /// Adversarial garbage bytes fed into `decode_cdc_packet` must never panic and must obey `max_out`.
    #[test]
    fn prop_fastcdc_decode_never_panics_on_garbage(
        garbage in proptest::collection::vec(any::<u8>(), 0..8192),
    ) {
        let max_out = 16 * 1024;
        if let Ok(CdcDecodeOutcome::Reassembled { body, .. }) =
            decode_cdc_packet(&garbage, max_out, |_| None)
        {
            prop_assert!(body.len() <= max_out);
        }
    }

    /// Zstd Prefix+LDM delta compression roundtrips arbitrary base+body pairs bit-exact.
    #[test]
    fn prop_zstd_prefix_delta_roundtrip_is_bit_exact(
        base in proptest::collection::vec(any::<u8>(), 0..16 * 1024),
        suffix in proptest::collection::vec(any::<u8>(), 0..8 * 1024),
        use_prefix in any::<bool>(),
    ) {
        let pool = ZstdPool::new(1, 1, 20, 1000);
        let mut body = base.clone();
        body.extend_from_slice(&suffix);
        let prefix = if use_prefix && !base.is_empty() {
            Some(base.as_slice())
        } else {
            None
        };
        match pool.compress_sync(&body, prefix, false).unwrap() {
            CompressOutcome::Compressed(wire) => {
                let restored = pool
                    .decompress_sync(&wire, prefix, body.len() + 1024)
                    .unwrap();
                prop_assert_eq!(restored.as_ref(), body.as_slice());
            }
            CompressOutcome::NegativeRatio => {}
        }
    }
}
