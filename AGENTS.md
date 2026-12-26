# AGENTS.md — Repository Guide for AI Coding Agents & Contributors

This repository contains **VeloGate**, a dual-end lossless bandwidth & transport optimization engine for AI API gateways written in Rust (8 workspace crates) with an embedded React 19 + HeroUI v3 WebUI.

## 1. Repository Layout

- `crates/vg-proto`: Wire protocol (`X-VG-*` headers, `x-vg-*` Fail-Closed encodings, `Capabilities`, `ConfigSnapshot`, `ControlFrame`, HMAC auth).
- `crates/vg-codec`: Base64/multipart blob scanner, pooled Zstd Prefix+LDM codec, FastCDC hybrid chunker, anonymous file spill (`O_TMPFILE`/unlink).
- `crates/vg-cache`: Byte-budgeted W-TinyLFU caches (`moka`): Edge LZ4 `BaseCache`, zero-plaintext `EdgeBlobIndex`/`EdgeChunkIndex`, Origin `BaseCache`/`BlobCache`/`ChunkCache`.
- `crates/vg-sse`: SSE micro-batcher (`SseCoalescerBody`), heartbeat throttling, streaming `gzip` (`zlib-rs` + `Z_SYNC_FLUSH`), `brotli`, `zstd`, static `sse-v1` dictionary, return policy engine.
- `crates/vg-edge`: Edge proxy server, L0–L3 outbound pipeline, `409` transparent auto-retry, HTTP/1.1 + H2 + QUIC `origin-link` clients, HRW multi-origin pool, `/proc/net/dev` + `TCP_INFO` + `quinn` telemetry, WSS control client.
- `crates/vg-origin`: Origin server (`:9443` TLS H1/H2 + `:9444` QUIC `origin-link`), SHA-256 verification, host router, return pre-compression.
- `crates/vg-panel`: Decoupled control plane (embeddable via `origin --with-panel` or standalone `panel`), SQLite WAL storage + hourly downsampling, Argon2id auth + rate limiting, WSS hub, `rust-embed` WebUI.
- `crates/vg-cli`: Single binary entry point (`edge`, `origin`, `panel`, `doctor`, `nginx-snippet`, `schema`) with `mimalloc` global allocator.
- `web/`: React 19 + TypeScript (`strict: true`) + Vite 6 + Tailwind CSS v4 + open-source `@heroui/react` v3 + Recharts bilingual (`EN`/`zh-CN`) WebUI with Biome & Vitest (compiled into `web/dist/` and embedded into `vg-panel`).
- `deploy/`: Production `systemd` units, Nginx golden configs, `install.sh`, `ab-switch.sh`, `99-velogate.conf`, and `origin/edge.example.toml`.
- `schemas/`: Auto-generated JSON Schemas (`edge.schema.json`, `origin.schema.json`, `panel.schema.json`) via `schemars`.
- `fuzz/`: Standalone `cargo-fuzz` libFuzzer suite (`blob_scanner`, `cdc_decode`, `header_parse`, `tunnel_frame`).
- `docs/`: `ARCHITECTURE.md`, `PROTOCOL.md`, `DEPLOYMENT.md`, `OBSERVABILITY.md`, and `adr/` (Architecture Decision Records).

## 2. Non-Negotiable Security & Reliability Invariants

Never weaken or bypass any of the following invariants:

1. **Bit-Exact Losslessness**: Never re-encode images, rewrite JSON structure, or mutate prompt bytes. Origin MUST verify full-body `SHA-256` against `X-VG-Body-SHA256` before forwarding to upstream AI gateways.
2. **Fail-Closed Encoding**: Outbound compressed payloads MUST carry custom `Content-Encoding: x-vg-*` so incompatible origins reject with `415` instead of forwarding stripped skeletons.
3. **Trust Boundary Isolation**: Edge MUST unconditionally strip incoming client `X-VG-*` headers. Origin MUST authenticate requests (timestamped constant-time HMAC-SHA256 or QUIC `AuthHelloV2`/`AuthOkV2` mutual challenge) and strip all `X-VG-*` headers before forwarding upstream.
4. **Tenant Isolation**: All BaseCache, BlobIndex, ChunkIndex, and sessionless clustering keys MUST stay partitioned by `tenant_scope = SHA-256(Authorization)[0..8]` to prevent cross-tenant compression side channels.
5. **Decompression Bomb & OOM Protection**: Enforce `pledged_src_size <= max_decompressed_bytes` and streaming byte caps; keep Edge `CCtx`/`DCtx` pooled, bounded by `compress_concurrency`, with `O_TMPFILE`/unlink spill for oversized bodies.
6. **Zero Telemetry Leakage**: Never persist prompt bodies, response bodies, or plaintext API keys in SQLite or ring buffers; Live Inspector MUST stream only while a viewer is subscribed and stop immediately on disconnect.
7. **Zero-Regression Streaming**: First SSE chunk MUST flush at `0 ms` (zero TTFT regression), and critical markers (`[DONE]`, `message_stop`, `tool_calls`, `error`) MUST hard-flush immediately.
8. **Open-Source License Hygiene**: Keep all code compatible with `Apache-2.0`. Never commit proprietary/commercial component source code, real secrets, tokens, private domains, or server IPs.

## 3. Build, Test & Verification Commands

WebUI must be built before Rust compilation because `vg-panel` embeds `web/dist/` via `rust-embed`:

```bash
# 1. WebUI lint (Biome), strict typecheck, unit tests (Vitest) & production build
pnpm --dir web install --frozen-lockfile
pnpm --dir web lint
pnpm --dir web typecheck
pnpm --dir web test
pnpm --dir web build

# 2. Shell scripts, Rust formatting, Clippy, supply-chain audit & full workspace tests (incl. proptest)
shellcheck deploy/*.sh scripts/*.sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo deny check
cargo audit
cargo test --workspace --locked

# 3. Release binary & reproducible benchmarks
cargo build --release --locked -p vg-cli
cargo run --release -p vg-edge --example m1_bench
cargo run --release -p vg-edge --example m3_bench
```

Or use `just check` / `just test` (see `justfile`).

## 4. Coding & Commit Conventions

- Follow Rust Edition 2024 idioms (`rustfmt.toml` + `clippy.toml`, zero warnings under `-D warnings`).
- Keep `Cargo.lock` and `web/pnpm-lock.yaml` updated and committed whenever dependencies change.
- Frontend uses HeroUI v3 compound components (`Card.Header`, `Card.Content`, `onPress` instead of `onClick` on HeroUI buttons) with Tailwind CSS v4 + `oklch` CSS variables—never introduce HeroUI v2 patterns (`HeroUIProvider`, `framer-motion`).
- Use Conventional Commits (`feat(...)`, `fix(...)`, `docs(...)`, `chore(...)`, `refactor(...)`, `test(...)`).
- Update `CHANGELOG.md` and affected files in `docs/` when changing protocol headers, config schemas, CLI flags, or deployment scripts.
