#![no_main]

use libfuzzer_sys::fuzz_target;
use vg_codec::{CdcDecodeOutcome, decode_cdc_packet};

fuzz_target!(|data: &[u8]| {
    const MAX_OUT: usize = 256 * 1024;
    if let Ok(CdcDecodeOutcome::Reassembled { body, .. }) =
        decode_cdc_packet(data, MAX_OUT, |_| None)
    {
        assert!(body.len() <= MAX_OUT);
    }
});
