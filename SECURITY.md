# Security Policy & Reliability Invariants

**VeloGate** sits on the critical data path of production AI API gateways. Any encoding bug, cross-tenant cache leak, or memory exhaustion could cause upstream billing damage, data exposure, or service outages.

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

- Use GitHub **Private Vulnerability Reporting** (Security Advisories) if enabled on the repository, or contact the maintainers privately.
- Include the affected component (`vg-edge`, `vg-origin`, `vg-panel`, `vg-codec`, `vg-proto`), reproduction steps, and impact assessment.
- We aim to acknowledge reports within 48 hours and publish fixes with clear upgrade instructions.

## Non-Negotiable Security & Reliability Invariants

Every PR and release is audited against the following hard boundaries:

### 1. Bit-Exact Losslessness & Prompt Cache Safety
- **Zero Semantic Mutation**: Never re-encode images, rewrite JSON keys/whitespace, or alter prompt bytes.
- **Mandatory Full-Body SHA-256 Gate**: Origin MUST verify `SHA-256(reassembled_body) == X-VG-Body-SHA256` before forwarding to any upstream AI gateway; any mismatch returns `409 Conflict` (`hash-mismatch`) and blocks upstream forwarding.
- **Client-Encoded Payload Safety**: Incoming requests carrying non-`identity` `Content-Encoding` pass through unchanged by default (`decode_client_encoding = false`).

### 2. Fail-Closed Encoding & Trust Boundary Isolation
- **Fail-Closed Wire Encodings**: Transformed outbound payloads MUST carry proprietary `Content-Encoding: x-vg-*` headers so incompatible origins reject with `415 Unsupported Media Type` instead of forwarding skeletons.
- **Unconditional Header Stripping**: Edge strips all client-supplied `X-VG-*` headers on ingress. Origin strips all `X-VG-*` headers before forwarding upstream.
- **Mutual Authentication**:
  - HTTP/H2 requests carry timestamped constant-time HMAC-SHA256 signatures (`X-VG-Auth`, replay window `±120 s`).
  - QUIC `origin-link` tunnels enforce mutual challenge authentication (`AuthHelloV2` / `AuthOkV2`) with a 16-byte client nonce, blocking UDP MitM impersonation.
  - Origin `/__vg/capabilities`, `/__vg/origin-link/has-blobs`, and `/metrics` are gated by `verify_request_auth`.

### 3. Strict Tenant Isolation (Anti-CRIME/BREACH)
- All `BaseCache`, `BlobIndex`, `ChunkIndex`, and sessionless prefix-clustering keys are strictly partitioned by `tenant_scope = SHA-256(Authorization)[0..8]`.
- Cross-tenant dictionary or attachment sharing is prohibited.

### 4. Decompression Bomb & OOM Protection
- Origin enforces `pledged_src_size <= max_decompressed_bytes` and streaming byte caps during Zstd decompression, FastCDC reassembly, and blob reassembly.
- Edge bounds compression concurrency (`compress_concurrency`), caps `CCtx`/`DCtx` pool size and `max_window_log`, enforces `max_inflight_body_mb` with anonymous `O_TMPFILE`/unlink disk spill, and runs under systemd `MemoryMax` + `CPUQuota`.
- Zero `unsafe` code outside audited Linux syscall wrappers (`TCP_INFO`, `sysconf`, `getrlimit`); zero `.unwrap()` calls in production library/binary code (`clippy::unwrap_used = "deny"`).

### 5. Control Plane & Zero-Leak Observability
- **Zero Plaintext Persistence**: SQLite and Edge ring buffers NEVER store prompt bodies, response bodies, or plaintext API keys (only truncated SHA-256 fingerprints).
- **Zero Idle Telemetry Leakage**: Live Inspector streams over WSS only while an authenticated viewer is subscribed (`LiveViewerGuard` RAII stops streaming immediately on disconnect).
- **Brute-Force & Session Hardening**: Panel `/api/auth/login` and `/api/nodes/register` enforce per-IP sliding-window rate limiting before Argon2id verification (`429 Too Many Requests` + `Retry-After`), same-origin policy, HTTPS `HttpOnly; Secure; SameSite=Lax` cookies, and admin-authenticated `/metrics`.

### 6. Streaming & Upstream Stability
- First SSE token MUST flush at `0 ms` (zero TTFT regression); critical markers (`[DONE]`, `message_stop`, `tool_calls`, `error`) hard-flush immediately.
- Nginx integration enforces `proxy_buffering off`, `proxy_cache off`, `proxy_next_upstream off` (preventing duplicate billed POST retries), and `gzip off`.
- Production deployments with A/B hot-switching (`deploy/ab-switch.sh`) synchronize `systemd enable/disable` on every slot cutover.
