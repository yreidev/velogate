## Summary

<!-- Briefly describe what this PR changes and why. -->

## Type of Change

- [ ] Bug fix (non-breaking change fixing an issue)
- [ ] New feature (non-breaking change adding functionality)
- [ ] Breaking / protocol change (requires capability negotiation or migration)
- [ ] Documentation / deployment improvement

## Verification Checklist

- [ ] `pnpm --dir web typecheck && pnpm --dir web build` passes
- [ ] `cargo fmt --all -- --check` passes
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passes
- [ ] `cargo test --workspace --locked` passes
- [ ] Security & losslessness invariants in `AGENTS.md` and `SECURITY.md` remain intact
- [ ] `CHANGELOG.md` and relevant `docs/` updated (if applicable)
- [ ] No real secrets, tokens, private domains, or proprietary third-party code included
