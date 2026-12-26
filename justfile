# VeloGate common developer tasks (install `just` from https://github.com/casey/just)

set shell := ["bash", "-euo", "pipefail", "-c"]

# List available recipes
default:
    @just --list

# Install WebUI dependencies and build embedded bundle
web-build:
    pnpm --dir web install --frozen-lockfile
    pnpm --dir web typecheck
    pnpm --dir web build

# Run formatting, Clippy, WebUI typecheck/build, and full workspace tests
check: web-build
    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets -- -D warnings
    cargo test --workspace --locked

# Run supply-chain license & vulnerability gates (cargo-deny + cargo-audit)
audit:
    cargo deny check
    cargo audit

# Format Rust code
fmt:
    cargo fmt --all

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
