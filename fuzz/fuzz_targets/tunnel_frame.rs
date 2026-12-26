#![no_main]

use libfuzzer_sys::fuzz_target;
use vg_proto::{ControlFrame, TunnelRequestHead, TunnelResponseHead, decode_payload};

fuzz_target!(|data: &[u8]| {
    let _ = decode_payload::<ControlFrame>(data);
    let _ = decode_payload::<TunnelRequestHead>(data);
    let _ = decode_payload::<TunnelResponseHead>(data);
});
