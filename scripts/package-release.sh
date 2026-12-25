#!/usr/bin/env bash
set -euo pipefail

# Shared deterministic release packager used by both .cnb.yml and GitHub Actions.
# Usage: bash scripts/package-release.sh <version-tag> <amd64|arm64> [binary-path] [out-dir]

TAG="${1:?Usage: $0 <version-tag> <amd64|arm64> [binary-path] [out-dir]}"
ARCH="${2:?Usage: $0 <version-tag> <amd64|arm64> [binary-path] [out-dir]}"
BIN_PATH="${3:-target/release/velogate}"
OUT_DIR="${4:-dist}"

if [[ ! -x "${BIN_PATH}" ]]; then
  echo "Error: release binary not found or not executable: ${BIN_PATH}" >&2
  exit 1
fi

PKG_NAME="velogate-${TAG}-linux-${ARCH}"
STAGE_ROOT="$(mktemp -d)"
trap 'rm -rf "${STAGE_ROOT}"' EXIT

PKG_DIR="${STAGE_ROOT}/${PKG_NAME}"
mkdir -p "${PKG_DIR}/deploy" "${OUT_DIR}"

install -m 0755 "${BIN_PATH}" "${PKG_DIR}/velogate"
cp -a deploy/. "${PKG_DIR}/deploy/"
chmod +x "${PKG_DIR}/deploy/ab-switch.sh" "${PKG_DIR}/deploy/install.sh"
for doc in README.md CHANGELOG.md SECURITY.md; do
  [[ -f "${doc}" ]] && cp "${doc}" "${PKG_DIR}/"
done

TARBALL="${OUT_DIR}/${PKG_NAME}.tar.gz"
tar -C "${STAGE_ROOT}" -czf "${TARBALL}" "${PKG_NAME}"

(
  cd "${OUT_DIR}"
  sha256sum "${PKG_NAME}.tar.gz" > "${PKG_NAME}.tar.gz.sha256"
)

echo "Packaged release artifact:"
ls -lh "${TARBALL}" "${TARBALL}.sha256"
cat "${TARBALL}.sha256"
