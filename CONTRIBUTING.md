# Contributing to VeloGate

Thank you for your interest in contributing to **VeloGate**! Every bug report, documentation improvement, benchmark, and pull request helps make AI API transport faster and more cost-effective.

## Development Prerequisites

- **Rust**: `1.95+` (Edition 2024, with `rustfmt` and `clippy`)
- **Node.js & pnpm**: Node `22+` and `pnpm 10+`
- **Native build tools**: `cmake`, `clang`, `pkg-config` (for `libzstd` and `aws-lc-rs`)
- Optional: [`just`](https://github.com/casey/just) task runner or cloud dev containers (`.cnb.yml` / `.ide/Dockerfile`)

## Quick Local Check

`vg-panel` embeds `web/dist/` at compile time, so always build the WebUI before compiling or testing Rust:

```bash
pnpm --dir web install --frozen-lockfile
pnpm --dir web typecheck
pnpm --dir web build

cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
```

Or run `just check`.

## Architecture & Invariants

Before modifying core data-plane or control-plane code, please read:

- [`AGENTS.md`](AGENTS.md) — module map and non-negotiable security/losslessness invariants
- [`docs/PROTOCOL.md`](docs/PROTOCOL.md) — `X-VG-*` wire contract, Fail-Closed `x-vg-*` encodings, `409` self-healing, and QUIC `origin-link`
- [`SECURITY.md`](SECURITY.md) — security checklist and vulnerability reporting

Key rules for every PR:

1. **Zero data loss**: Never modify prompt content, JSON key order, or image bytes; preserve full-body `SHA-256` verification.
2. **Tenant isolation**: Keep caches and deduplication indexes scoped by `tenant_scope`.
3. **Zero idle monitoring traffic**: Never push per-request traces unless a Live Inspector viewer is actively subscribed.
4. **Lockfiles & docs**: Update `Cargo.lock` / `web/pnpm-lock.yaml` when changing dependencies, and update `CHANGELOG.md` and `docs/` for user-visible or protocol changes.
5. **License compliance**: All contributions must be compatible with the project's **Apache-2.0** license; do not submit proprietary or commercial third-party component code.

## Commit Style & Pull Requests

- Use [Conventional Commits](https://www.conventionalcommits.org/): `feat(scope): ...`, `fix(scope): ...`, `docs(scope): ...`, `refactor(scope): ...`, `test(scope): ...`, `chore(scope): ...`.
- Keep PRs focused and include regression tests for bug fixes or protocol changes.
- Verify CI passes cleanly before requesting review.

## Security Issues

Please **do not** open public GitHub issues for security vulnerabilities. Follow the private reporting process in [`SECURITY.md`](SECURITY.md).
