# VeloGate Fuzzing Suite (`cargo-fuzz`)

Standalone libFuzzer targets covering all untrusted byte & wire-protocol parsers on the critical path:

| Target | Surface Covered | Security Invariant |
|---|---|---|
| `blob_scanner` | `vg-codec` Base64/multipart scanner + strip/reassemble | Never panics; bit-exact roundtrip |
| `cdc_decode` | `vg-codec` FastCDC postcard manifest & reassembler | Never panics; obeys `max_out` OOM cap |
| `header_parse` | `vg-proto` `Content-Encoding`, `X-VG-*` headers, HMAC auth | Fail-closed; zero panics on adversarial UTF-8 |
| `tunnel_frame` | `vg-proto` QUIC `ControlFrame` / `TunnelRequestHead` / `TunnelResponseHead` | Bounded decoding; zero panics |

## Running Locally or on CI (Nightly Rust)

```bash
cargo install cargo-fuzz
cargo +nightly fuzz run cdc_decode -- -max_total_time=60
cargo +nightly fuzz run blob_scanner -- -max_total_time=60
cargo +nightly fuzz run header_parse -- -max_total_time=60
cargo +nightly fuzz run tunnel_frame -- -max_total_time=60
```
