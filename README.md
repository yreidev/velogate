<div align="center">

# VeloGate

**Bit-Exact Lossless Dual-End Bandwidth & Transport Acceleration Engine for AI API Gateways**

[![CI](https://github.com/yreidev/velogate/actions/workflows/ci.yml/badge.svg)](https://github.com/yreidev/velogate/actions/workflows/ci.yml)
[![CodeQL](https://github.com/yreidev/velogate/actions/workflows/codeql.yml/badge.svg)](https://github.com/yreidev/velogate/actions/workflows/codeql.yml)
[![License](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-1.95%2B%20(Edition%202024)-orange.svg)](Cargo.toml)
[![Release](https://img.shields.io/badge/Release-v0.3.0-brightgreen.svg)](https://github.com/yreidev/velogate/releases)
[![Platforms](https://img.shields.io/badge/Linux-amd64%20%7C%20arm64%20(gnu%20%2B%20musl)-informational.svg)](docs/DEPLOYMENT.md)
[![Supply Chain](https://img.shields.io/badge/cargo--deny%20%2B%20audit-0%20warnings-brightgreen.svg)](deny.toml)

**English** | [简体中文](README.zh-CN.md)

</div>

---

**VeloGate** sits transparently behind your existing Edge Nginx and Origin AI gateway (OpenAI / Anthropic / Gemini / New API / One API / LiteLLM / CCHP). Rather than plain Zstd compression, it eliminates repeated multimodal images and multi-turn conversation history on the wire using **content-addressed blob deduplication**, **multi-base Zstd Prefix Delta**, **FastCDC hybrid chunking**, **SSE micro-batching with a dedicated `sse-v1` dictionary**, and a **multiplexed QUIC `origin-link` tunnel**—reducing cross-region backhaul traffic by **95%+** while enforcing **full-body SHA-256 bit-exact losslessness** (zero prompt mutation, zero image re-encoding, zero Prompt Cache invalidation).

## Production Benchmarks

Measured on a real dual-VPS production link (**1 vCPU / 2 GiB bidirectional-billed Edge ↔ 8 vCPU / 32 GiB Origin**, `62 ms` RTT, QUIC `origin-link`):

| Workload | Real Measured Result | Notes |
|---|---|---|
| **24h Production Mixed Traffic (7,539 reqs)** | **`8.38 GiB → 399 MiB`** (**`95.4%` saved**) | Outbound **`23.4×`** (steady **`25.3×`**); L1 blob dedup saved **`3.55 GiB`** |
| **Multimodal Agent Turn (Delta + L1 Blob Dedup)** | **`13.1 MiB → 5.32 KiB`** (**`2,528×`**) | Single turns observed up to **`14,655×`** (`11.4 MiB → 819 B`), zero image bytes stored on Edge |
| **Cold-Start New Sessions (FastCDC Hybrid)** | **`22.2× – 106.0×`** | Shared `system` prompts & MCP `tools` deduplicated on Turn 1 |
| **Bidirectional SSE Return (`zstd(sse-v1) → gzip`)** | Origin IN **`6.1× – 12.3×`** / Client OUT **`5.7× – 6.9×`** | `0 ms` first-token flush + `15 ms` micro-batching (cuts SSE frames `4.2×–5.3×`) |
| **Origin Restart Resilience** | **`~233–400 ms`** graceful restart, **`0` HTTP 502s** | QUIC `CONNECTION_CLOSE` + automatic Edge reconnect & pre-header retry |

## Embedded Observability WebUI

Single-binary embedded WebUI built with **React 19 + Tailwind CSS v4 + open-source HeroUI v3 + Recharts** (`0 B` idle monitoring leakage—Live Inspector streams only while a viewer is open):

![VeloGate Overview Dashboard](docs/assets/webui-overview.jpg)

![VeloGate Live Inspector 3-Tab Drawer](docs/assets/webui-live-inspector.jpg)

## 30-Second Local Quickstart (Docker Compose)

Spin up a complete local stack (**Mock OpenAI/SSE Gateway + VeloGate Origin/Panel + VeloGate Edge over QUIC**) in one command:

```bash
docker compose up --build -d
```

- **WebUI Panel**: open `http://localhost:9090` (demo credentials: `admin` / `velogate-demo-pass`)
- **Edge AI Endpoint**: send multi-turn requests to `http://localhost:18080/v1/chat/completions`

```bash
# Test streaming SSE through Edge -> QUIC origin-link -> Origin -> Mock AI Gateway
curl -N http://localhost:18080/v1/chat/completions \
  -H "Authorization: Bearer sk-demo-key" \
  -H "Content-Type: application/json" \
  -d '{"model":"velogate-demo-model","stream":true,"messages":[{"role":"user","content":"Hello VeloGate!"}]}'
```

Shut down cleanly with `docker compose down -v`.

Pre-built multi-arch OCI images (`linux/amd64` + `linux/arm64`) are also published to GitHub Container Registry on each release tag:

```bash
docker pull ghcr.io/yreidev/velogate:latest
```

## Architecture

```mermaid
flowchart LR
    Client["AI Clients\n(Claude Code / Codex / OpenAI SDK)"] -->|"HTTPS :443"| EdgeNginx["Existing Edge Nginx\n(TLS / Certs / WAF / Web Console)"]
    EdgeNginx -->|"AI routes (/v1, /v1beta)\ngzip off, buffering off"| EdgeVG["VeloGate Edge\n(127.0.0.1:18080 / 18081 A/B)"]
    EdgeVG -->|"QUIC :9444 / H2 :9443 origin-link\n(95%+ smaller, mutual HMAC auth)"| OriginVG["VeloGate Origin\n(Decode + Full-Body SHA-256 Verify)"]
    OriginVG -->|"Exact original bytes\n(X-VG-* stripped)"| AiGW["Upstream AI Gateway\n(New API / One API / LiteLLM / CCHP)"]
    AiGW -->|"SSE / JSON"| OriginVG
    OriginVG -->|"out_only: raw | bidirectional: zstd(sse-v1)"| EdgeVG
    EdgeVG -->|"Client-safe gzip/br/raw"| EdgeNginx
    EdgeVG -.->|"WSS Control Plane\n(60s Zstd rollups + on-demand live stream)"| Panel["VeloGate Panel\n(SQLite WAL + Embedded WebUI)"]
```

## Key Features

- **Zero-Disruption Nginx Sidecar**: Keep your existing Nginx for TLS, certificates, WAF, and web consoles. VeloGate Edge handles AI API routes on loopback with zero-downtime A/B slot switching (`18080 ↔ 18081`) and automatic `systemd enable/disable` boot sync.
- **Four-Stage Lossless Outbound Pipeline (L0–L3)**:
  - **L1 Content-Addressed Blob Dedup**: Protocol-agnostic Base64 (including `data:...;base64,` & `\/` escapes) and `multipart/form-data` extraction with Shannon-entropy filtering; Edge stores only 64-byte hashes (zero plaintext images in RAM).
  - **L2 Multi-Base Zstd Prefix Delta + FastCDC**: Tenant-isolated LZ4-compressed Edge `BaseCache` (`3×–5×` higher session density), sessionless `xxh3` prefix clustering, 4-base candidate window for parallel sub-agents, plus FastCDC hybrid chunking for cold starts and `>4 MiB` contexts.
  - **L3 Fail-Closed & Self-Healing**: Custom `Content-Encoding: x-vg-*` (`415` on incompatible origins), mandatory full-body `SHA-256` verification, and transparent `409` auto-retry (`missing-base` / incremental `missing-blob` / `missing-chunk`).
- **Unidirectional & Bidirectional Billing Native**:
  - Single `billing_mode` (`out_only` / `bidirectional`) supports mixed fleets;
  - Origin `zstd(sse-v1)` pre-compression + Edge real-time streaming transcode to client `gzip` (`Z_SYNC_FLUSH`), `0 ms` first-token SSE micro-batching, keepalive throttling, and instant per-API-Key kill-switch.
- **QUIC `origin-link` & Multi-Origin High Availability**:
  - Persistent `quinn` QUIC tunnel (`AuthHelloV2`/`AuthOkV2` mutual HMAC-SHA256 challenge, dynamic header dictionary, async Stream 0 `AckBlobs` & `HasBlobs`, graceful `CONNECTION_CLOSE` zero-502 restarts) with automatic H2 fallback and HRW multi-origin failover pool.
- **Billing-Grade Observability & Hardening**:
  - Real `quinn::Connection::stats()`, Linux `TCP_INFO`, `/proc/net/dev` host NIC TX isolation, 4-leg bidirectional accounting, bilingual (`EN` / `中文`) WebUI, OpenMetrics/Prometheus `/metrics` endpoints (Edge loopback, HMAC-gated Origin, admin-gated Panel), hourly SQLite WAL downsampling (`>7d` rolled into 1h buckets), Argon2id login rate-limiting + HTTPS `Secure` cookies, TOML JSON Schemas (`velogate schema`), and `velogate doctor` kernel tuning audit.

## Production Deployment

For full dual-VPS installation (`deploy/install.sh` with `gnu` + 100% static `musl` binaries for `amd64`/`arm64`), Nginx golden snippets, A/B zero-downtime upgrades, and firewall rules, see **[docs/DEPLOYMENT.md](docs/DEPLOYMENT.md)**.

## Documentation

| Document | Description |
|---|---|
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | Single-binary roles, 8-crate Rust workspace layout, and technology stack |
| [docs/PROTOCOL.md](docs/PROTOCOL.md) | L0–L3 wire pipeline, `X-VG-*` headers, `409` recovery, return matrix, and `origin-link` |
| [docs/DEPLOYMENT.md](docs/DEPLOYMENT.md) | Dual-VPS deployment guide, Nginx snippets, A/B upgrades, hardware tiers, and releases |
| [docs/OBSERVABILITY.md](docs/OBSERVABILITY.md) | 4-leg billing, `TCP_INFO` / `quinn` telemetry, zero-leak control plane, and WebUI |
| [docs/adr/README.md](docs/adr/README.md) | Architecture Decision Records (ADRs) explaining core protocol & security trade-offs |
| [fuzz/README.md](fuzz/README.md) | Standalone `cargo-fuzz` libFuzzer suite for untrusted parsers & wire frames |
| [schemas/](schemas/) | Auto-generated JSON Schemas for `edge.toml`, `origin.toml`, and `panel.toml` |
| [ROADMAP.md](ROADMAP.md) | M1 → M2 → M3 → M3.5 milestones and real-VPS verification benchmarks |
| [SECURITY.md](SECURITY.md) | Security & reliability invariants and private vulnerability reporting |
| [AGENTS.md](AGENTS.md) | Architecture map, invariants, and verification commands for contributors & AI agents |
| [CONTRIBUTING.md](CONTRIBUTING.md) | Development workflow, PR checklist, and coding conventions |
| [CHANGELOG.md](CHANGELOG.md) | Release history |

## Tech Stack

- **Data & Control Plane**: Rust (`1.95+`, Edition 2024) · `tokio` · `hyper 1.x` · `quinn` (QUIC) · `rustls` (`aws-lc-rs`) · `zstd`/`zstd-safe` · `fastcdc` · `lz4_flex` · `flate2` (`zlib-rs`) · `brotli` · `moka` (W-TinyLFU) · `mimalloc` · `axum` · `rusqlite` (bundled WAL) · `rust-embed`
- **Embedded WebUI**: React 19 · TypeScript · Vite 6 · Tailwind CSS v4 · `@heroui/react` v3 (open-source) · Recharts

## License

Licensed under the [Apache License 2.0](LICENSE).
