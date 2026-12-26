# ADR-0002: Zero-Plaintext Edge Blob Index and LZ4-Compressed Edge BaseCache

- **Status**: Accepted
- **Date**: 2026-12-25

## Context

Premium low-latency Edge VPS nodes (e.g., CN2 GIA / CMIN2) typically have severe RAM constraints (`1–2 GiB` total RAM, `512M–1024M` systemd `MemoryMax`), while Origin servers have abundant RAM (`16–32 GiB+`). Multimodal AI agent turns regularly carry `5–20 MiB` of Base64 screenshots per request.

## Decision

1. **Zero-Plaintext `EdgeBlobIndex` and `EdgeChunkIndex`**: Edge NEVER caches raw image bytes or FastCDC chunk bytes in memory. Edge stores only compact `(origin_id, tenant_scope, sha256)` ACK existence entries (~64 bytes per entry) in a bounded W-TinyLFU cache. Only Origin stores the actual blob/chunk bytes (`OriginBlobCache` / `OriginChunkCache`).
2. **LZ4-Compressed `EdgeBaseCache`**: Edge stores multi-turn text skeletons in LZ4 frame format (`lz4_flex`), increasing active session density by `3×–5×` within a `192–384 MiB` budget while decompressing in `<0.5 ms` on cache hit. Because Origin stores uncompressed bases, Origin `base_cache_mb` should be sized at `>= 6×–10×` Edge's `base_cache_mb`.
3. **Strict Tenant Isolation**: All cache keys are partitioned by `tenant_scope = SHA-256(Authorization)[0..8]` to eliminate cross-tenant compression oracle (CRIME/BREACH-style) side channels.

## Consequences

- A `1 vCPU / 2 GiB` Edge VPS comfortably deduplicates gigabytes of multimodal attachments per day with `<350 MiB` RSS.
- Edge cache eviction or Origin restart never causes client errors because `409 Conflict` self-healing resends only missing blobs/chunks or falls back transparently.
