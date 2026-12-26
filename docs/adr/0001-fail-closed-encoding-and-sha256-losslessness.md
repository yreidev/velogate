# ADR-0001: Fail-Closed `x-vg-*` Encodings and Mandatory Full-Body SHA-256 Verification

- **Status**: Accepted
- **Date**: 2026-12-25

## Context

VeloGate sits in front of production AI API gateways serving paid LLM inference. Two failure modes would cause catastrophic silent corruption or Prompt Cache invalidation:
1. Forwarding a blob-stripped skeleton or Zstd delta payload to an unconfigured or incompatible origin that treats it as raw JSON.
2. Rewriting JSON whitespace/key ordering or lossily re-encoding multimodal images, which alters prompt bytes and breaks upstream provider Prompt Caching (Anthropic / OpenAI / Gemini).

## Decision

1. **Fail-Closed Custom Content-Encodings**: Every outbound VeloGate-transformed body MUST carry a proprietary `Content-Encoding: x-vg-*` token (`x-vg-zstd`, `x-vg-delta+zstd`, `x-vg-cdc+zstd`, `x-vg-skel`, `x-vg-skel+zstd`, `x-vg-skel+delta+zstd`, `x-vg-skel+cdc+zstd`). Any standard HTTP server or mismatched Origin that does not understand `x-vg-*` MUST reject with `415 Unsupported Media Type`, triggering Edge's transparent raw-body fallback instead of silently passing corrupted skeletons upstream.
2. **Bit-Exact Losslessness**: Edge NEVER parses/re-serializes JSON or re-encodes images; it performs byte-range scanning and lossless compression only.
3. **Mandatory Full-Body SHA-256 Gate**: Edge sends `X-VG-Body-SHA256` over the original raw request bytes. Origin MUST verify `SHA-256(reassembled_body) == X-VG-Body-SHA256` before forwarding upstream; any mismatch triggers `409 Conflict` (`hash-mismatch`) and transparent Edge retry.

## Consequences

- Upstream AI providers receive the exact byte sequence sent by the client (100% Prompt Cache compatible).
- Misconfigurations fail safe (`415` -> automatic passthrough) rather than causing silent upstream billing damage.
