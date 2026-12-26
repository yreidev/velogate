# ADR-0004: Zero-Leak On-Demand Control Plane and SQLite WAL Hourly Downsampling

- **Status**: Accepted
- **Date**: 2026-12-25

## Context

On metered Edge VPS nodes (especially bidirectional-billed links), continuously shipping per-request telemetry to a remote collector wastes the exact bandwidth VeloGate is built to save. Additionally, requiring an external PostgreSQL/ClickHouse/Prometheus stack for a two-VPS gateway dramatically raises deployment friction.

## Decision

1. **Zero-Leak Telemetry Protocol**: Edge aggregates billing metrics locally and uploads a single Zstd-compressed `MetricRollup` frame once every `60 s` (~200 B). Per-request `LiveTraceSample` metadata is retained solely in a local 5,000-entry in-memory ring buffer on Edge and is streamed over WSS **only** while an authenticated WebUI viewer is actively subscribed (`LiveViewerGuard` RAII stops streaming immediately on tab close).
2. **Embedded SQLite WAL with Automatic Retention**: Panel embeds SQLite (`rusqlite` bundled) in WAL mode inside the single `velogate` binary. An hourly background maintenance job compacts fine-grained `60 s` rollups older than 7 days into exact `3600 s` hourly buckets (zero byte loss), prunes hourly buckets older than 365 days and anomalies older than 30 days, and runs `PRAGMA optimize` + passive WAL checkpoint.
3. **Optional Prometheus Scraping**: Edge (loopback), Origin (HMAC-authenticated), and Panel (admin-authenticated) also expose OpenMetrics `/metrics` endpoints for teams with existing Prometheus/Grafana stacks.

## Consequences

- Single-binary deployment with zero external database dependencies and bounded disk usage (~10–30 MiB/year).
- Zero idle telemetry bandwidth leakage and zero plaintext prompt or API key persistence.
