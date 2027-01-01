#!/usr/bin/env bash
set -euo pipefail

# =============================================================================
# VeloGate 生产一键安装 / 升级脚本（支持 CNB / GitHub 私有仓库 Token 与 musl 静态包检查）
#
# 用法示例：
#   # 1. 上线前免 root 体检宿主机架构与 glibc/musl 兼容性
#   bash install.sh --check-compat
#
#   # 2. 从 GitHub 公开仓库安装（默认源，自动匹配 gnu / musl 静态包）
#   sudo bash install.sh --role edge --version latest --source github --repo yreidev/velogate
#
#   # 3. 从 CNB 私有仓库安装（支持 --token 或环境变量 CNB_TOKEN）
#   export CNB_TOKEN="your_cnb_access_token"
#   sudo -E bash install.sh --role origin --version latest --source cnb --repo June-Ink/velogate
#
#   # 4. 旧版系统（Ubuntu 20.04 / Debian 11 / CentOS 7 / Alpine）自动或强制拉取 musl 静态包
#   sudo -E bash install.sh --role edge --version latest --libc musl --source github --repo yreidev/velogate
#
#   # 5. 离线 / 本地已下载的 tarball 安装（安装前自动做静态/glibc 兼容性预检）
#   sudo bash install.sh --role edge --tarball ./velogate-v0.3.1-linux-amd64-musl.tar.gz
# =============================================================================

ROLE="edge"          # origin | edge | panel
SOURCE="github"      # github | cnb
REPO="${VELOGATE_REPO:-yreidev/velogate}"
VERSION="${VELOGATE_VERSION:-}"
TOKEN=""
LIBC_MODE="${VELOGATE_LIBC:-auto}" # auto | gnu | musl
TARBALL=""
APPLY_SYSCTL=1
CHECK_COMPAT_ONLY=0

usage() {
  cat <<'EOF'
Usage: sudo bash install.sh [OPTIONS]

Options:
  --role <origin|edge|panel>  Node role to install (default: edge)
  --source <github|cnb>       Release hosting source (default: github)
  --repo <owner/repo>         Repository slug (default: yreidev/velogate)
  --version <vX.Y.Z|latest>   Release tag to install (default: latest when downloading)
  --token <token>             Access token for private CNB/GitHub repos
                              (or set env CNB_TOKEN / GITHUB_TOKEN / GH_TOKEN / VELOGATE_TOKEN)
  --libc <auto|gnu|musl>      Select glibc or static musl package (default: auto)
  --tarball <path>            Install from a local release .tar.gz archive
  --check-compat              Check host arch, libc/glibc floor, and optional --tarball binary
                              compatibility without modifying the system (no root required)
  --no-sysctl                 Skip installing /etc/sysctl.d/99-velogate.conf
  -h, --help                  Show this help
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --role) ROLE="${2:?missing --role value}"; shift 2 ;;
    --source) SOURCE="${2:?missing --source value}"; shift 2 ;;
    --repo) REPO="${2:?missing --repo value}"; shift 2 ;;
    --version) VERSION="${2:?missing --version value}"; shift 2 ;;
    --token) TOKEN="${2:?missing --token value}"; shift 2 ;;
    --libc) LIBC_MODE="${2:?missing --libc value}"; shift 2 ;;
    --tarball) TARBALL="${2:?missing --tarball value}"; shift 2 ;;
    --check-compat) CHECK_COMPAT_ONLY=1; shift ;;
    --no-sysctl) APPLY_SYSCTL=0; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "Unknown argument: $1" >&2; usage; exit 1 ;;
  esac
done

case "${ROLE}" in
  origin|edge|panel) ;;
  *) echo "Error: --role must be one of origin|edge|panel (got '${ROLE}')" >&2; exit 1 ;;
esac

case "${SOURCE}" in
  cnb|github) ;;
  *) echo "Error: --source must be cnb or github (got '${SOURCE}')" >&2; exit 1 ;;
esac

case "${LIBC_MODE}" in
  auto|gnu|musl) ;;
  *) echo "Error: --libc must be one of auto|gnu|musl (got '${LIBC_MODE}')" >&2; exit 1 ;;
esac

# Resolve token from CLI flag or environment (never echoed to logs)
if [[ -z "${TOKEN}" ]]; then
  if [[ "${SOURCE}" == "cnb" ]]; then
    TOKEN="${CNB_TOKEN:-${VELOGATE_TOKEN:-}}"
  else
    TOKEN="${GITHUB_TOKEN:-${GH_TOKEN:-${VELOGATE_TOKEN:-}}}"
  fi
fi

RAW_ARCH="$(uname -m)"
case "${RAW_ARCH}" in
  x86_64|amd64)  ARCH="amd64" ;;
  aarch64|arm64) ARCH="arm64" ;;
  *) echo "Error: unsupported architecture '${RAW_ARCH}'" >&2; exit 1 ;;
esac

# Compare dotted major.minor versions: returns 0 if $1 >= $2
version_ge() {
  local a_maj a_min b_maj b_min
  IFS='.' read -r a_maj a_min _ <<< "${1:-0.0}"
  IFS='.' read -r b_maj b_min _ <<< "${2:-0.0}"
  a_maj="${a_maj//[^0-9]/}"; a_min="${a_min//[^0-9]/}"
  b_maj="${b_maj//[^0-9]/}"; b_min="${b_min//[^0-9]/}"
  a_maj="${a_maj:-0}"; a_min="${a_min:-0}"
  b_maj="${b_maj:-0}"; b_min="${b_min:-0}"
  (( a_maj > b_maj || (a_maj == b_maj && a_min >= b_min) ))
}

HOST_LIBC="unknown"
HOST_GLIBC=""
detect_host_libc() {
  local ldd_out=""
  if command -v ldd >/dev/null 2>&1; then
    ldd_out="$(ldd --version 2>&1 || true)"
    if grep -qi 'musl' <<< "${ldd_out}"; then
      HOST_LIBC="musl"
      return
    fi
    local ver
    ver="$(head -n 1 <<< "${ldd_out}" | grep -oE '[0-9]+\.[0-9]+' | tail -n 1 || true)"
    if [[ -n "${ver}" ]]; then
      HOST_LIBC="glibc"
      HOST_GLIBC="${ver}"
      return
    fi
  fi
  if ls /lib/ld-musl-*.so* >/dev/null 2>&1 || ls /usr/lib/ld-musl-*.so* >/dev/null 2>&1; then
    HOST_LIBC="musl"
    return
  fi
  if command -v getconf >/dev/null 2>&1; then
    local gc
    gc="$(getconf GNU_LIBC_VERSION 2>/dev/null || true)"
    local ver
    ver="$(grep -oE '[0-9]+\.[0-9]+' <<< "${gc}" | head -n 1 || true)"
    if [[ -n "${ver}" ]]; then
      HOST_LIBC="glibc"
      HOST_GLIBC="${ver}"
      return
    fi
  fi
}

detect_host_libc

# CNB gnu builds run on Ubuntu 24.04 (glibc 2.38+); GitHub gnu builds run on Ubuntu 22.04 (glibc 2.35)
if [[ "${SOURCE}" == "github" ]]; then
  MIN_GLIBC="2.35"
else
  MIN_GLIBC="2.38"
fi

SELECTED_LIBC="${LIBC_MODE}"
LIBC_REASON="user override (--libc ${LIBC_MODE})"
if [[ "${LIBC_MODE}" == "auto" ]]; then
  if [[ "${HOST_LIBC}" == "musl" ]]; then
    SELECTED_LIBC="musl"
    LIBC_REASON="host uses musl libc (Alpine/minimal Linux)"
  elif [[ "${HOST_LIBC}" == "glibc" ]] && version_ge "${HOST_GLIBC}" "${MIN_GLIBC}"; then
    SELECTED_LIBC="gnu"
    LIBC_REASON="host glibc ${HOST_GLIBC} >= ${MIN_GLIBC} (${SOURCE} gnu floor)"
  elif [[ "${HOST_LIBC}" == "glibc" ]]; then
    SELECTED_LIBC="musl"
    LIBC_REASON="host glibc ${HOST_GLIBC} < ${MIN_GLIBC} (${SOURCE} gnu floor) -> static musl required"
  else
    SELECTED_LIBC="musl"
    LIBC_REASON="unable to confirm host glibc version -> static musl chosen for safety"
  fi
fi

asset_name_for() {
  local ver="$1"
  local arch="$2"
  local libc="$3"
  if [[ "${libc}" == "musl" ]]; then
    echo "velogate-${ver}-linux-${arch}-musl.tar.gz"
  else
    echo "velogate-${ver}-linux-${arch}.tar.gz"
  fi
}

# Verify an extracted binary's static/dynamic linkage and runtime compatibility BEFORE installing
verify_binary_compat() {
  local bin="$1"
  local expected_libc="${2:-auto}"
  local is_static=0
  local ldd_check=""
  local file_out=""

  chmod +x "${bin}"
  if command -v file >/dev/null 2>&1; then
    file_out="$(file -b "${bin}" 2>/dev/null || true)"
    if grep -qE 'statically linked|static-pie linked' <<< "${file_out}"; then
      is_static=1
    fi
  fi

  if [[ "${is_static}" -eq 0 ]] && command -v readelf >/dev/null 2>&1; then
    readelf_l="$(readelf -l "${bin}" 2>/dev/null || true)"
    if ! grep -q 'INTERP' <<< "${readelf_l}"; then
      is_static=1
    fi
  fi

  if [[ "${is_static}" -eq 0 ]] && command -v ldd >/dev/null 2>&1; then
    ldd_check="$(ldd "${bin}" 2>&1 || true)"
    if grep -qE 'not a dynamic executable|statically linked' <<< "${ldd_check}"; then
      is_static=1
    else
      if grep -qE 'not found|GLIBC_[0-9]+\.[0-9]+.*not found' <<< "${ldd_check}"; then
        echo "Error: extracted binary is NOT compatible with this host's libc!" >&2
        echo "${ldd_check}" | grep -E 'not found|GLIBC_' >&2 || true
        echo "Hint: re-run with --libc musl to install the fully static musl release package." >&2
        return 1
      fi
    fi
  fi

  if [[ "${is_static}" -eq 1 ]]; then
    echo "      Binary linkage check: STATIC (zero glibc/shared-library dependencies; portable across Linux distros)"
  else
    echo "      Binary linkage check: DYNAMIC (host ${HOST_LIBC} ${HOST_GLIBC:-unknown})"
    if [[ "${expected_libc}" == "musl" ]]; then
      echo "Error: expected a static musl binary, but dynamic shared library dependencies were detected!" >&2
      [[ -n "${file_out}" ]] && echo "      file: ${file_out}" >&2
      [[ -n "${ldd_check}" ]] && echo "${ldd_check}" >&2
      return 1
    fi
  fi

  local ver_out=""
  if ! ver_out="$("${bin}" --version 2>&1)"; then
    echo "Error: binary failed runtime preflight ('velogate --version'):" >&2
    echo "${ver_out}" >&2
    if grep -q 'GLIBC_' <<< "${ver_out}"; then
      echo "Hint: host glibc (${HOST_GLIBC:-unknown}) is too old for this gnu build. Use --libc musl." >&2
    fi
    return 1
  fi
  echo "      Runtime preflight OK: ${ver_out}"
}

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "${TMP_DIR}"' EXIT

if [[ "${CHECK_COMPAT_ONLY}" -eq 1 ]]; then
  echo "VeloGate Host & Package Compatibility Check"
  echo "  Host arch:         ${RAW_ARCH} -> ${ARCH}"
  echo "  Host libc:         ${HOST_LIBC}${HOST_GLIBC:+ ${HOST_GLIBC}}"
  echo "  Release source:    ${SOURCE} (gnu minimum glibc: ${MIN_GLIBC})"
  echo "  Selected variant:  ${SELECTED_LIBC} (${LIBC_REASON})"
  echo "  Expected asset:    $(asset_name_for "${VERSION:-vX.Y.Z}" "${ARCH}" "${SELECTED_LIBC}")"
  if [[ -n "${TOKEN}" ]]; then
    echo "  Auth token:        configured (masked)"
  else
    echo "  Auth token:        not set (public repo mode; set --token or CNB_TOKEN/GITHUB_TOKEN for private repos)"
  fi
  if [[ -n "${TARBALL}" ]]; then
    [[ -f "${TARBALL}" ]] || { echo "Error: tarball not found: ${TARBALL}" >&2; exit 1; }
    echo "  Inspecting local tarball: ${TARBALL}"
    tar -xzf "${TARBALL}" -C "${TMP_DIR}"
    BIN_PATH="$(find "${TMP_DIR}" -maxdepth 3 -type f -name velogate | head -n 1)"
    [[ -n "${BIN_PATH}" ]] || { echo "Error: velogate binary not found inside tarball" >&2; exit 1; }
    EXPECT_LIBC="${LIBC_MODE}"
    if [[ "${EXPECT_LIBC}" == "auto" && "${TARBALL}" == *-musl.tar.gz ]]; then
      EXPECT_LIBC="musl"
    fi
    verify_binary_compat "${BIN_PATH}" "${EXPECT_LIBC}"
  fi
  exit 0
fi

if [[ "${EUID}" -ne 0 ]]; then
  echo "Error: please run as root (sudo -E bash install.sh ...), or pass --check-compat for a non-root check." >&2
  exit 1
fi

# Build secure curl config file for Authorization header (never exposed in ps argv)
CURL_AUTH_ARGS=()
if [[ -n "${TOKEN}" ]]; then
  CURL_AUTH_CFG="${TMP_DIR}/curl-auth.cfg"
  (
    umask 077
    printf 'header = "Authorization: Bearer %s"\n' "${TOKEN}" > "${CURL_AUTH_CFG}"
  )
  CURL_AUTH_ARGS=(-K "${CURL_AUTH_CFG}")
fi

extract_json_tag_name() {
  local json_file="$1"
  if command -v python3 >/dev/null 2>&1; then
    python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print(d.get("tag_name",""))' "${json_file}" 2>/dev/null || true
  elif command -v jq >/dev/null 2>&1; then
    jq -r '.tag_name // empty' "${json_file}" 2>/dev/null || true
  else
    sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "${json_file}" | head -n 1
  fi
}

extract_github_asset_url() {
  local json_file="$1"
  local target_name="$2"
  if command -v python3 >/dev/null 2>&1; then
    python3 -c '
import json, sys
data = json.load(open(sys.argv[1]))
name = sys.argv[2]
for a in data.get("assets", []):
    if a.get("name") == name:
        print(a.get("url", ""))
        break
' "${json_file}" "${target_name}" 2>/dev/null || true
  elif command -v jq >/dev/null 2>&1; then
    jq -r --arg name "${target_name}" '.assets[]? | select(.name == $name) | .url' "${json_file}" 2>/dev/null | head -n 1
  else
    awk -v target="\"name\": \"${target_name}\"" '
      /"url": "https:\/\/api\.github\.com\/repos\/[^"]+\/releases\/assets\/[0-9]+"/ {
        last_url = $0
        sub(/^.*"url": "/, "", last_url)
        sub(/".*$/, "", last_url)
      }
      index($0, target) > 0 && last_url != "" {
        print last_url
        exit
      }
    ' "${json_file}"
  fi
}

download_release_file() {
  local asset_name="$1"
  local dest_path="$2"
  local optional="${3:-0}"
  local http_code="000"

  if [[ "${SOURCE}" == "cnb" ]]; then
    local url
    if [[ -n "${TOKEN}" ]]; then
      url="https://api.cnb.cool/${REPO}/-/releases/download/${VERSION}/${asset_name}"
    else
      url="https://cnb.cool/${REPO}/-/releases/download/${VERSION}/${asset_name}"
    fi
    http_code="$(curl -sSL --retry 3 "${CURL_AUTH_ARGS[@]}" -o "${dest_path}" -w '%{http_code}' "${url}" || echo "000")"
  else
    if [[ -n "${TOKEN}" ]]; then
      local asset_api_url
      asset_api_url="$(extract_github_asset_url "${GH_RELEASE_JSON}" "${asset_name}")"
      if [[ -z "${asset_api_url}" ]]; then
        http_code="404"
      else
        http_code="$(curl -sSL --retry 3 "${CURL_AUTH_ARGS[@]}" \
          -H "Accept: application/octet-stream" \
          -H "X-GitHub-Api-Version: 2022-11-28" \
          -o "${dest_path}" -w '%{http_code}' "${asset_api_url}" || echo "000")"
      fi
    else
      local url="https://github.com/${REPO}/releases/download/${VERSION}/${asset_name}"
      http_code="$(curl -sSL --retry 3 -o "${dest_path}" -w '%{http_code}' "${url}" || echo "000")"
    fi
  fi

  if [[ "${http_code}" =~ ^2[0-9][0-9]$ ]] && [[ -s "${dest_path}" ]]; then
    return 0
  fi

  rm -f "${dest_path}"
  if [[ "${optional}" -eq 1 ]]; then
    return 1
  fi

  echo "Error: failed to download '${asset_name}' from ${SOURCE} (${REPO}@${VERSION}, HTTP ${http_code})." >&2
  if [[ "${http_code}" == "401" || "${http_code}" == "403" || "${http_code}" == "404" ]]; then
    if [[ -z "${TOKEN}" ]]; then
      echo "Hint: if '${REPO}' is a private repository, pass --token <TOKEN> or export CNB_TOKEN / GITHUB_TOKEN." >&2
    fi
    if [[ "${asset_name}" == *-musl.tar.gz ]]; then
      echo "Hint: this release (${VERSION}) may not publish -musl static assets yet. Upgrade to a release with musl assets or pass --tarball." >&2
    fi
  fi
  return 1
}

if [[ -z "${TARBALL}" ]]; then
  echo "[1/7] Host compatibility check: arch=${ARCH}, libc=${HOST_LIBC}${HOST_GLIBC:+ ${HOST_GLIBC}} -> variant=${SELECTED_LIBC} (${LIBC_REASON})"

  GH_RELEASE_JSON="${TMP_DIR}/gh-release.json"
  if [[ "${SOURCE}" == "cnb" ]]; then
    if [[ -z "${VERSION}" || "${VERSION}" == "latest" ]]; then
      echo "[2/7] Resolving latest CNB release for ${REPO}..."
      CNB_LATEST_JSON="${TMP_DIR}/cnb-latest.json"
      CNB_HTTP="$(curl -sSL "${CURL_AUTH_ARGS[@]}" -H "Accept: application/json" \
        -o "${CNB_LATEST_JSON}" -w '%{http_code}' \
        "https://api.cnb.cool/${REPO}/-/releases/latest" || echo "000")"
      if [[ ! "${CNB_HTTP}" =~ ^2[0-9][0-9]$ ]]; then
        echo "Error: failed to query CNB latest release (HTTP ${CNB_HTTP})." >&2
        if [[ -z "${TOKEN}" ]]; then
          echo "Hint: for private CNB repos, pass --token <CNB_TOKEN> or export CNB_TOKEN=..." >&2
        fi
        exit 1
      fi
      VERSION="$(extract_json_tag_name "${CNB_LATEST_JSON}")"
      [[ -n "${VERSION}" ]] || { echo "Error: failed to parse tag_name from CNB latest release response" >&2; exit 1; }
      echo "      Resolved latest CNB release: ${VERSION}"
    fi
  else
    if [[ -z "${VERSION}" || "${VERSION}" == "latest" ]]; then
      echo "[2/7] Resolving latest GitHub release for ${REPO}..."
      GH_META_URL="https://api.github.com/repos/${REPO}/releases/latest"
    else
      echo "[2/7] Resolving GitHub release metadata for ${REPO}@${VERSION}..."
      GH_META_URL="https://api.github.com/repos/${REPO}/releases/tags/${VERSION}"
    fi
    if [[ -n "${TOKEN}" || -z "${VERSION}" || "${VERSION}" == "latest" ]]; then
      GH_HTTP="$(curl -sSL "${CURL_AUTH_ARGS[@]}" \
        -H "Accept: application/vnd.github+json" \
        -H "X-GitHub-Api-Version: 2022-11-28" \
        -o "${GH_RELEASE_JSON}" -w '%{http_code}' "${GH_META_URL}" || echo "000")"
      if [[ ! "${GH_HTTP}" =~ ^2[0-9][0-9]$ ]]; then
        echo "Error: failed to query GitHub release metadata (HTTP ${GH_HTTP})." >&2
        if [[ -z "${TOKEN}" ]]; then
          echo "Hint: for private GitHub repos, pass --token <GITHUB_TOKEN> or export GITHUB_TOKEN=..." >&2
        fi
        exit 1
      fi
      if [[ -z "${VERSION}" || "${VERSION}" == "latest" ]]; then
        VERSION="$(extract_json_tag_name "${GH_RELEASE_JSON}")"
        [[ -n "${VERSION}" ]] || { echo "Error: failed to parse tag_name from GitHub release response" >&2; exit 1; }
        echo "      Resolved latest GitHub release: ${VERSION}"
      fi
    fi
  fi

  ASSET="$(asset_name_for "${VERSION}" "${ARCH}" "${SELECTED_LIBC}")"
  TARBALL="${TMP_DIR}/${ASSET}"
  SHA_FILE="${TMP_DIR}/${ASSET}.sha256"

  echo "[2/7] Downloading ${ASSET} from ${SOURCE} (${REPO}@${VERSION}${TOKEN:+, authenticated})..."
  download_release_file "${ASSET}" "${TARBALL}" 0
  if download_release_file "${ASSET}.sha256" "${SHA_FILE}" 1; then
    echo "      Verifying SHA-256 checksum..."
    (cd "${TMP_DIR}" && sha256sum -c "$(basename "${SHA_FILE}")")
  else
    echo "      Warning: .sha256 checksum file not found at release URL, continuing."
  fi
else
  [[ -f "${TARBALL}" ]] || { echo "Error: local tarball not found: ${TARBALL}" >&2; exit 1; }
  echo "[1/7] Host compatibility check: arch=${ARCH}, libc=${HOST_LIBC}${HOST_GLIBC:+ ${HOST_GLIBC}}"
  echo "[2/7] Using local tarball ${TARBALL}..."
fi

echo "[3/7] Extracting release archive & running static/glibc compatibility preflight..."
tar -xzf "${TARBALL}" -C "${TMP_DIR}"
BIN_PATH="$(find "${TMP_DIR}" -maxdepth 3 -type f -name velogate | head -n 1)"
DEPLOY_DIR="$(find "${TMP_DIR}" -maxdepth 3 -type d -name deploy | head -n 1 || true)"
[[ -n "${BIN_PATH}" ]] || { echo "Error: velogate binary not found inside tarball" >&2; exit 1; }

EXPECT_LIBC="${SELECTED_LIBC}"
if [[ -n "${TARBALL}" && "${LIBC_MODE}" == "auto" ]]; then
  if [[ "${TARBALL}" == *-musl.tar.gz ]]; then
    EXPECT_LIBC="musl"
  else
    EXPECT_LIBC="auto"
  fi
fi
verify_binary_compat "${BIN_PATH}" "${EXPECT_LIBC}"

echo "[4/7] Installing /usr/local/bin/velogate and system user..."
install -m 0755 "${BIN_PATH}" /usr/local/bin/velogate
if ! id -u velogate >/dev/null 2>&1; then
  useradd --system --no-create-home --shell /usr/sbin/nologin velogate
fi
install -d -m 0750 -o velogate -g velogate \
  /etc/velogate /var/lib/velogate /var/lib/velogate/upgrade /var/lib/velogate/upgrade/staging \
  /var/lib/velogate-hub /var/lib/velogate-hub/upgrade /var/lib/velogate-hub/upgrade/staging

echo "[5/7] Installing systemd units & example configs (preserving existing configs)..."
if [[ -n "${DEPLOY_DIR}" ]]; then
  case "${ROLE}" in
    origin)
      install -m 0644 "${DEPLOY_DIR}/velogate-origin.service" /etc/systemd/system/velogate-origin.service
      if [[ ! -f /etc/velogate/origin.toml && -f "${DEPLOY_DIR}/origin.example.toml" ]]; then
        install -m 0600 -o velogate -g velogate "${DEPLOY_DIR}/origin.example.toml" /etc/velogate/origin.toml
        echo "      Created starter /etc/velogate/origin.toml (please edit secrets & routes!)"
      fi
      ;;
    edge)
      install -m 0644 "${DEPLOY_DIR}/velogate-edge@.service" /etc/systemd/system/velogate-edge@.service
      if [[ -f "${DEPLOY_DIR}/ab-switch.sh" ]]; then
        install -m 0755 "${DEPLOY_DIR}/ab-switch.sh" /usr/local/bin/velogate-ab-switch
      fi
      if [[ ! -f /etc/velogate/edge-18080.toml && -f "${DEPLOY_DIR}/edge.example.toml" ]]; then
        install -m 0600 -o velogate -g velogate "${DEPLOY_DIR}/edge.example.toml" /etc/velogate/edge-18080.toml
        echo "      Created starter /etc/velogate/edge-18080.toml (please edit origin/hub/token!)"
      fi
      ;;
    panel)
      install -m 0644 "${DEPLOY_DIR}/velogate-panel.service" /etc/systemd/system/velogate-panel.service
      if [[ ! -f /etc/velogate/panel.toml && -f "${DEPLOY_DIR}/panel.example.toml" ]]; then
        install -m 0600 -o velogate -g velogate "${DEPLOY_DIR}/panel.example.toml" /etc/velogate/panel.toml
        echo "      Created starter /etc/velogate/panel.toml (please edit public URLs & secrets!)"
      fi
      ;;
  esac

  # Install minimal-privilege OTA host updater (enables 1-click WebUI upgrades without SSH)
  if [[ -f "${DEPLOY_DIR}/velogate-updater.sh" ]]; then
    install -m 0755 "${DEPLOY_DIR}/velogate-updater.sh" /usr/local/bin/velogate-updater
  fi
  if [[ -f "${DEPLOY_DIR}/velogate-updater.service" && -f "${DEPLOY_DIR}/velogate-updater.path" ]]; then
    install -m 0644 "${DEPLOY_DIR}/velogate-updater.service" /etc/systemd/system/velogate-updater.service
    install -m 0644 "${DEPLOY_DIR}/velogate-updater.path" /etc/systemd/system/velogate-updater.path
  fi
  if [[ ! -f /etc/velogate/updater.conf ]]; then
    UPD_STATE_DIR="/var/lib/velogate"
    UPD_NGINX_CONF=""
    if [[ "${ROLE}" == "origin" || "${ROLE}" == "panel" ]]; then
      UPD_STATE_DIR="/var/lib/velogate-hub"
    else
      UPD_NGINX_CONF="$(grep -rlE 'server[[:space:]]+127\.0\.0\.1:(18080|18081)\b' /etc/nginx/conf.d /etc/nginx/sites-enabled /etc/nginx/sites-available 2>/dev/null | head -n 1 || true)"
    fi
    cat > /etc/velogate/updater.conf <<UPDEOF
# VeloGate host updater config (root-owned; node process cannot modify)
ROLE="${ROLE}"
STATE_DIR="${UPD_STATE_DIR}"
EDGE_NGINX_CONF="${UPD_NGINX_CONF}"
UPDEOF
    chmod 0644 /etc/velogate/updater.conf
    echo "      Created /etc/velogate/updater.conf (ROLE=${ROLE}${UPD_NGINX_CONF:+, EDGE_NGINX_CONF=${UPD_NGINX_CONF}})"
  fi

  if [[ "${APPLY_SYSCTL}" -eq 1 && -f "${DEPLOY_DIR}/99-velogate.conf" ]]; then
    install -m 0644 "${DEPLOY_DIR}/99-velogate.conf" /etc/sysctl.d/99-velogate.conf
    sysctl --system >/dev/null 2>&1 || true
    echo "[6/7] Applied /etc/sysctl.d/99-velogate.conf (BBR/fq/16MiB buffers)."
  else
    echo "[6/7] Skipped sysctl tuning."
  fi
fi

if command -v systemctl >/dev/null 2>&1; then
  systemctl daemon-reload
  if [[ -f /etc/systemd/system/velogate-updater.path ]]; then
    systemctl enable --now velogate-updater.path >/dev/null 2>&1 || true
  fi
fi

echo "[7/7] Running host kernel & network diagnostics (velogate doctor)..."
/usr/local/bin/velogate --version
/usr/local/bin/velogate doctor || true

cat <<EOF

Install complete (role=${ROLE}, arch=${ARCH}, variant=${EXPECT_LIBC}). Next steps:
  - Origin: edit /etc/velogate/origin.toml -> sudo systemctl enable --now velogate-origin
  - Panel:  edit /etc/velogate/panel.toml  -> sudo systemctl enable --now velogate-panel
  - Edge:   edit /etc/velogate/edge-18080.toml -> sudo systemctl enable --now velogate-edge@18080
  - Upgrade Edge with zero downtime: sudo velogate-ab-switch /etc/nginx/conf.d/velogate.conf
EOF
