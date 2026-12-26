# VeloGate common developer tasks (install `just` from https://github.com/casey/just)

set shell := ["bash", "-euo", "pipefail", "-c"]

# List available recipes
default:
    @just --list

# Install WebUI dependencies, lint (Biome), typecheck (strict), test (Vitest), and build
web-build:
    pnpm --dir web install --frozen-lockfile
    pnpm --dir web lint
    pnpm --dir web typecheck
    pnpm --dir web test
    pnpm --dir web build

# Run full verification suite (WebUI + Rust fmt/clippy/tests + ShellCheck)
check: web-build
    shellcheck deploy/*.sh scripts/*.sh
    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets -- -D warnings
    cargo test --workspace --locked

# Run supply-chain license & vulnerability gates (cargo-deny + cargo-audit)
audit:
    cargo deny check
    cargo audit

# Format Rust & WebUI code
fmt:
    cargo fmt --all
    pnpm --dir web format

# Regenerate TOML JSON Schemas into schemas/
schemas: web-build
    mkdir -p schemas
    cargo run --locked -p vg-cli -- schema --target edge > schemas/edge.schema.json
    cargo run --locked -p vg-cli -- schema --target origin > schemas/origin.schema.json
    cargo run --locked -p vg-cli -- schema --target panel > schemas/panel.schema.json

# Build release binary (requires web/dist built first)
build-release: web-build
    cargo build --release --locked -p vg-cli

# Run reproducible M1 and M3 benchmarks
bench: web-build
    cargo run --release -p vg-edge --example m1_bench
    cargo run --release -p vg-edge --example m3_bench

# Start local Docker Compose quickstart (Mock AI gateway + Origin/Panel + Edge)
demo-up:
    docker compose up --build -d

# Stop local Docker Compose quickstart
demo-down:
    docker compose down -v
