# Architecture Decision Records (ADRs)

This directory documents non-obvious architectural trade-offs in **VeloGate** so human contributors and AI coding agents understand *why* key invariants exist before proposing changes.

| ADR | Title | Status |
|---|---|---|
| [0001](0001-fail-closed-encoding-and-sha256-losslessness.md) | Fail-Closed `x-vg-*` Encodings and Mandatory Full-Body SHA-256 Verification | Accepted |
| [0002](0002-zero-plaintext-edge-blob-index-and-lz4-basecache.md) | Zero-Plaintext Edge Blob Index and LZ4-Compressed Edge BaseCache | Accepted |
| [0003](0003-quic-origin-link-with-postcard-and-mutual-hmac.md) | QUIC `origin-link` Binary Tunnel with `postcard` Framing and Mutual HMAC Auth | Accepted |
| [0004](0004-zero-leak-control-plane-and-sqlite-wal-downsampling.md) | Zero-Leak On-Demand Control Plane and SQLite WAL Hourly Downsampling | Accepted |
