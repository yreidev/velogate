#![no_main]

use bytes::Bytes;
use libfuzzer_sys::fuzz_target;
use vg_codec::{BlobScanConfig, reassemble_body, scan_blobs, strip_blobs};

fuzz_target!(|data: &[u8]| {
    let spans = scan_blobs(data, Some("application/json"), BlobScanConfig::default());
    if let Ok(stripped) = strip_blobs(data, &spans) {
        let fetched: Vec<_> = spans
            .iter()
            .map(|s| (*s, Bytes::copy_from_slice(&data[s.offset..s.offset + s.len])))
            .collect();
        if let Ok(restored) = reassemble_body(&stripped, &fetched, data.len().saturating_add(1024)) {
            assert_eq!(restored.as_ref(), data);
        }
    }
});
