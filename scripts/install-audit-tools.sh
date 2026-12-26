#!/usr/bin/env bash
# Install pinned prebuilt cargo-deny & cargo-audit binaries into a cache directory
# (idempotent: skips downloads when matching versions are already present).
set -euo pipefail

DEST="${1:-/cache/vg-tools}"
DENY_VER="0.22.3"
AUDIT_VER="0.23.0"
ARCH="$(uname -m)"

mkdir -p "${DEST}"

case "${ARCH}" in
  x86_64)
    DENY_URL="https://github.com/EmbarkStudios/cargo-deny/releases/download/${DENY_VER}/cargo-deny-${DENY_VER}-x86_64-unknown-linux-musl.tar.gz"
    AUDIT_URL="https://github.com/rustsec/rustsec/releases/download/cargo-audit%2Fv${AUDIT_VER}/cargo-audit-x86_64-unknown-linux-musl-v${AUDIT_VER}.tgz"
    ;;
  aarch64)
    DENY_URL="https://github.com/EmbarkStudios/cargo-deny/releases/download/${DENY_VER}/cargo-deny-${DENY_VER}-aarch64-unknown-linux-musl.tar.gz"
    AUDIT_URL="https://github.com/rustsec/rustsec/releases/download/cargo-audit%2Fv${AUDIT_VER}/cargo-audit-aarch64-unknown-linux-gnu-v${AUDIT_VER}.tgz"
    ;;
  *)
    echo "Unsupported architecture for prebuilt audit tools: ${ARCH}" >&2
    exit 1
    ;;
esac

if ! "${DEST}/cargo-deny" --version 2>/dev/null | grep -q "${DENY_VER}"; then
  echo "Installing cargo-deny ${DENY_VER} (${ARCH}) into ${DEST}..."
  tmp_dir="$(mktemp -d)"
  curl -fsSL "${DENY_URL}" | tar -xzf - -C "${tmp_dir}"
  install -m 0755 "${tmp_dir}"/*/cargo-deny "${DEST}/cargo-deny"
  rm -rf "${tmp_dir}"
fi

if ! "${DEST}/cargo-audit" --version 2>/dev/null | grep -q "${AUDIT_VER}"; then
  echo "Installing cargo-audit ${AUDIT_VER} (${ARCH}) into ${DEST}..."
  tmp_dir="$(mktemp -d)"
  curl -fsSL "${AUDIT_URL}" | tar -xzf - -C "${tmp_dir}"
  install -m 0755 "${tmp_dir}"/*/cargo-audit "${DEST}/cargo-audit"
  rm -rf "${tmp_dir}"
fi

"${DEST}/cargo-deny" --version
"${DEST}/cargo-audit" --version
