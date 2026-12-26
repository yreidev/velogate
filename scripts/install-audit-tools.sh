#!/usr/bin/env bash
# Install pinned prebuilt cargo-deny, cargo-audit, and shellcheck binaries into a cache directory
# (idempotent: skips downloads when matching versions are already present).
set -euo pipefail

DEST="${1:-/cache/vg-tools}"
DENY_VER="0.22.3"
AUDIT_VER="0.23.0"
SC_VER="v0.12.0"
ARCH="$(uname -m)"

mkdir -p "${DEST}"

case "${ARCH}" in
  x86_64)
    DENY_URL="https://github.com/EmbarkStudios/cargo-deny/releases/download/${DENY_VER}/cargo-deny-${DENY_VER}-x86_64-unknown-linux-musl.tar.gz"
    AUDIT_URL="https://github.com/rustsec/rustsec/releases/download/cargo-audit%2Fv${AUDIT_VER}/cargo-audit-x86_64-unknown-linux-musl-v${AUDIT_VER}.tgz"
    SC_URL="https://github.com/koalaman/shellcheck/releases/download/${SC_VER}/shellcheck-${SC_VER}.linux.x86_64.tar.gz"
    ;;
  aarch64)
    DENY_URL="https://github.com/EmbarkStudios/cargo-deny/releases/download/${DENY_VER}/cargo-deny-${DENY_VER}-aarch64-unknown-linux-musl.tar.gz"
    AUDIT_URL="https://github.com/rustsec/rustsec/releases/download/cargo-audit%2Fv${AUDIT_VER}/cargo-audit-aarch64-unknown-linux-gnu-v${AUDIT_VER}.tgz"
    SC_URL="https://github.com/koalaman/shellcheck/releases/download/${SC_VER}/shellcheck-${SC_VER}.linux.aarch64.tar.gz"
    ;;
  *)
    echo "Unsupported architecture for prebuilt audit tools: ${ARCH}" >&2
    exit 1
    ;;
esac

deny_ver_out="$("${DEST}/cargo-deny" --version 2>/dev/null || true)"
if ! grep -q "${DENY_VER}" <<< "${deny_ver_out}"; then
  echo "Installing cargo-deny ${DENY_VER} (${ARCH}) into ${DEST}..."
  tmp_dir="$(mktemp -d)"
  curl -fsSL "${DENY_URL}" | tar -xzf - -C "${tmp_dir}"
  install -m 0755 "${tmp_dir}"/*/cargo-deny "${DEST}/cargo-deny"
  rm -rf "${tmp_dir}"
fi

audit_ver_out="$("${DEST}/cargo-audit" --version 2>/dev/null || true)"
if ! grep -q "${AUDIT_VER}" <<< "${audit_ver_out}"; then
  echo "Installing cargo-audit ${AUDIT_VER} (${ARCH}) into ${DEST}..."
  tmp_dir="$(mktemp -d)"
  curl -fsSL "${AUDIT_URL}" | tar -xzf - -C "${tmp_dir}"
  install -m 0755 "${tmp_dir}"/*/cargo-audit "${DEST}/cargo-audit"
  rm -rf "${tmp_dir}"
fi

sc_ver_out="$("${DEST}/shellcheck" --version 2>/dev/null || true)"
if ! grep -q "${SC_VER#v}" <<< "${sc_ver_out}"; then
  echo "Installing shellcheck ${SC_VER} (${ARCH}) into ${DEST}..."
  tmp_dir="$(mktemp -d)"
  curl -fsSL "${SC_URL}" | tar -xzf - -C "${tmp_dir}"
  install -m 0755 "${tmp_dir}"/*/shellcheck "${DEST}/shellcheck"
  rm -rf "${tmp_dir}"
fi

"${DEST}/cargo-deny" --version
"${DEST}/cargo-audit" --version
"${DEST}/shellcheck" --version | head -n 2
