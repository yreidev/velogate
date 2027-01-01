#!/usr/bin/env bash
set -euo pipefail

# Shared deterministic release packager used by both .cnb.yml and GitHub Actions.
# Usage: bash scripts/package-release.sh <version-tag> <amd64|arm64|amd64-musl|arm64-musl> [binary-path] [out-dir]

TAG="${1:?Usage: $0 <version-tag> <amd64|arm64|amd64-musl|arm64-musl> [binary-path] [out-dir]}"
ARCH="${2:?Usage: $0 <version-tag> <amd64|arm64|amd64-musl|arm64-musl> [binary-path] [out-dir]}"
BIN_PATH="${3:-target/release/velogate}"
OUT_DIR="${4:-dist}"

if [[ ! -x "${BIN_PATH}" ]]; then
  echo "Error: release binary not found or not executable: ${BIN_PATH}" >&2
  exit 1
fi

# Verify binary linkage contract before packaging
echo "Inspecting release binary linkage (${ARCH}): ${BIN_PATH}"
if command -v file >/dev/null 2>&1; then
  file "${BIN_PATH}"
fi

if [[ "${ARCH}" == *-musl ]]; then
  # Hard gate: -musl release binaries MUST be 100% statically linked (no PT_INTERP / no glibc)
  if command -v readelf >/dev/null 2>&1; then
    READELF_L="$(readelf -l "${BIN_PATH}" 2>/dev/null || true)"
    if grep -q 'INTERP' <<< "${READELF_L}"; then
      echo "Error: musl release binary unexpectedly contains PT_INTERP (not statically linked)!" >&2
      readelf -d "${BIN_PATH}" | grep -E 'NEEDED|INTERP' >&2 || true
      exit 1
    fi
    READELF_D="$(readelf -d "${BIN_PATH}" 2>/dev/null || true)"
    if grep -q 'NEEDED' <<< "${READELF_D}"; then
      echo "Error: musl release binary unexpectedly declares dynamic DT_NEEDED dependencies!" >&2
      grep 'NEEDED' <<< "${READELF_D}" >&2 || true
      exit 1
    fi
  fi
  if command -v ldd >/dev/null 2>&1; then
    LDD_OUT="$(ldd "${BIN_PATH}" 2>&1 || true)"
    if ! grep -qE 'not a dynamic executable|statically linked' <<< "${LDD_OUT}"; then
      echo "Error: ldd reports dynamic dependencies on musl release binary:" >&2
      echo "${LDD_OUT}" >&2
      exit 1
    fi
  fi
  echo "Verified: ${BIN_PATH} is a pure static musl binary (0 dynamic dependencies)."
else
  # Transparently log maximum required GLIBC symbol version for gnu builds
  if command -v objdump >/dev/null 2>&1; then
    MAX_GLIBC="$(objdump -T "${BIN_PATH}" 2>/dev/null \
      | grep -oE 'GLIBC_[0-9]+\.[0-9]+' | sort -Vu | tail -n 1 || true)"
    [[ -n "${MAX_GLIBC}" ]] && echo "Detected glibc floor for gnu binary: ${MAX_GLIBC}"
  fi
fi

PKG_NAME="velogate-${TAG}-linux-${ARCH}"
STAGE_ROOT="$(mktemp -d)"
trap 'rm -rf "${STAGE_ROOT}"' EXIT

PKG_DIR="${STAGE_ROOT}/${PKG_NAME}"
mkdir -p "${PKG_DIR}/deploy" "${OUT_DIR}"

install -m 0755 "${BIN_PATH}" "${PKG_DIR}/velogate"
cp -a deploy/. "${PKG_DIR}/deploy/"
chmod +x "${PKG_DIR}/deploy/ab-switch.sh" "${PKG_DIR}/deploy/install.sh" "${PKG_DIR}/deploy/velogate-updater.sh"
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
