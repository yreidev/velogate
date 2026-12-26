#![no_main]

use libfuzzer_sys::fuzz_target;
use vg_proto::{
    RespPref, VgEncoding, decode_ack_blobs, decode_blob_spans, decode_missing_blobs,
    decode_sha256_hex, verify_auth,
};

fuzz_target!(|data: &[u8]| {
    if let Ok(s) = std::str::from_utf8(data) {
        let _ = VgEncoding::parse_header_value(s);
        let _ = RespPref::parse(s);
        let _ = decode_blob_spans(s);
        let _ = decode_ack_blobs(s);
        let _ = decode_missing_blobs(s);
        let _ = decode_sha256_hex(s);
        let _ = verify_auth("fuzz-secret", "node-1", "req-1", s, 1_700_000_000, 120);
    }
});
