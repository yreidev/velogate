# ADR-0003: QUIC `origin-link` Binary Tunnel with `postcard` Framing and Mutual HMAC Auth

- **Status**: Accepted
- **Date**: 2026-12-25

## Context

Cross-ocean links between Edge and Origin exhibit `50–180 ms` RTT and occasional packet loss. Running plain HTTP/1.1 or HTTP/2 over TCP incurs head-of-line blocking across concurrent AI requests, verbose ASCII header overhead on every turn, and repeated TLS/TCP handshakes. Using gRPC/Protobuf would add heavy codegen and HTTP/2 TCP head-of-line blocking without solving UDP-level multiplexing or custom async control frames.

## Decision

1. **Persistent QUIC Tunnel (`quinn`)**: Establish a persistent multiplexed QUIC connection (`ALPN: velogate-link/1`) between Edge and Origin with independent bidirectional streams per HTTP request and dedicated Control Stream 0.
2. **Compact `postcard` Framing + Dynamic Header Dictionary**: Encode request/response metadata (`TunnelRequestHead`, `TunnelResponseHead`, `ControlFrame`) via `postcard` (`default-features = false, features = ["alloc"]`) and deduplicate repeated HTTP headers (`Authorization`, `User-Agent`, etc.) with a per-connection dynamic header table.
3. **Mutual HMAC-SHA256 Challenge (`AuthHelloV2` / `AuthOkV2`)**: Because QUIC can use ephemeral self-signed certs for zero-config deployment, Stream 0 enforces mutual authentication using a client 16-byte nonce and constant-time HMAC-SHA256 proof of `shared_secret` from both Edge and Origin, blocking UDP MitM impersonation.
4. **Graceful Restart & Automatic Fallback**: Origin sends QUIC `CONNECTION_CLOSE` on `SIGTERM`; Edge reconnects and transparently retries pre-header requests once (0 HTTP 502s during upgrades), and falls back to H2/HTTP1 when QUIC UDP is unavailable.

## Consequences

- Zero TCP head-of-line blocking, real `quinn::Connection::stats()` telemetry (RTT, lost packets, UDP bytes), and async `AckBlobs`/`HasBlobs`/`RespStats` control frames on Stream 0.
- Minimal binary footprint with zero protobuf/gRPC runtime overhead.
