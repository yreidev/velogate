# syntax=docker/dockerfile:1.7

# ---------------------------------------------------------------------------
# Stage 1: Build embedded React 19 + HeroUI v3 WebUI (always native build arch)
# ---------------------------------------------------------------------------
FROM --platform=$BUILDPLATFORM node:22-bookworm-slim AS web-builder
WORKDIR /src/web

RUN corepack enable && corepack prepare pnpm@10 --activate

COPY web/package.json web/pnpm-lock.yaml ./
RUN pnpm install --frozen-lockfile

COPY web/ ./
RUN pnpm typecheck && pnpm build

# ---------------------------------------------------------------------------
# Stage 2: Build single Rust binary (with embedded web/dist)
# ---------------------------------------------------------------------------
FROM rust:1-bookworm AS rust-builder
WORKDIR /src

RUN apt-get update && apt-get install -y --no-install-recommends \
    clang \
    cmake \
    pkg-config \
    && rm -rf /var/lib/apt/lists/*

COPY Cargo.toml Cargo.lock ./
COPY crates/ ./crates/
COPY --from=web-builder /src/web/dist ./web/dist

RUN cargo build --release --locked -p vg-cli \
    && strip /src/target/release/velogate

# ---------------------------------------------------------------------------
# Stage 3: Minimal non-root runtime image
# ---------------------------------------------------------------------------
FROM debian:bookworm-slim AS runtime

LABEL org.opencontainers.image.title="VeloGate" \
      org.opencontainers.image.description="Bit-exact lossless dual-end bandwidth and transport acceleration engine for AI API gateways" \
      org.opencontainers.image.licenses="Apache-2.0"

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    curl \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system velogate \
    && useradd --system --gid velogate --home-dir /var/lib/velogate --shell /usr/sbin/nologin velogate \
    && mkdir -p /etc/velogate /var/lib/velogate /var/lib/velogate-hub \
    && chown -R velogate:velogate /etc/velogate /var/lib/velogate /var/lib/velogate-hub

COPY --from=rust-builder /src/target/release/velogate /usr/local/bin/velogate

USER velogate
WORKDIR /var/lib/velogate

EXPOSE 9090 9443 9444/udp 18080

ENTRYPOINT ["/usr/local/bin/velogate"]
CMD ["--help"]
