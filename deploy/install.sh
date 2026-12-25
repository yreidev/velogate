#!/usr/bin/env bash
set -euo pipefail

# =============================================================================
# VeloGate 生产一键安装 / 升级脚本（支持从 CNB Release 或 GitHub Release 拉取）
#
# 用法示例：
#   # 源站 VPS（自动安装二进制、systemd 单元、sysctl 与示例配置）
#   sudo bash install.sh --role origin --version v0.1.0 --source cnb --repo June-Ink/velogate
#
#   # 贵线前置 Edge VPS（从 GitHub Release 拉取并校验 SHA256）
#   sudo bash install.sh --role edge --version v0.1.0 --source github --repo <owner>/velogate
#
#   # 离线 / 本地已下载的 tarball 安装
#   sudo bash install.sh --role edge --tarball ./velogate-v0.1.0-linux-amd64.tar.gz
# =============================================================================

ROLE="edge"          # origin | edge | panel
SOURCE="cnb"         # cnb | github
REPO="${VELOGATE_REPO:-June-Ink/velogate}"
VERSION="${VELOGATE_VERSION:-}"
TARBALL=""
APPLY_SYSCTL=1

usage() {
  cat <<'EOF'
Usage: sudo bash install.sh [OPTIONS]

Options:
  --role <origin|edge|panel>  Node role to install (default: edge)
  --source <cnb|github>       Release hosting source (default: cnb)
  --repo <owner/repo>         Repository slug (default: June-Ink/velogate)
  --version <vX.Y.Z>          Release tag to install (required unless --tarball or --source github latest)
  --tarball <path>            Install from a local release .tar.gz archive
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
    --tarball) TARBALL="${2:?missing --tarball value}"; shift 2 ;;
    --no-sysctl) APPLY_SYSCTL=0; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "Unknown argument: $1" >&2; usage; exit 1 ;;
  esac
done

if [[ "${EUID}" -ne 0 ]]; then
  echo "Error: please run as root (sudo bash install.sh ...)." >&2
  exit 1
fi

case "${ROLE}" in
  origin|edge|panel) ;;
  *) echo "Error: --role must be one of origin|edge|panel (got '${ROLE}')" >&2; exit 1 ;;
esac

RAW_ARCH="$(uname -m)"
case "${RAW_ARCH}" in
  x86_64|amd64)  ARCH="amd64" ;;
  aarch64|arm64) ARCH="arm64" ;;
  *) echo "Error: unsupported architecture '${RAW_ARCH}'" >&2; exit 1 ;;
esac

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "${TMP_DIR}"' EXIT

if [[ -z "${TARBALL}" ]]; then
  if [[ "${SOURCE}" == "github" ]]; then
    if [[ -z "${VERSION}" || "${VERSION}" == "latest" ]]; then
      echo "[1/6] Resolving latest GitHub release for ${REPO}..."
      VERSION="$(curl -fsSL "https://api.github.com/repos/${REPO}/releases/latest" \
        | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
      [[ -n "${VERSION}" ]] || { echo "Error: failed to resolve latest GitHub release tag" >&2; exit 1; }
    fi
    ASSET="velogate-${VERSION}-linux-${ARCH}.tar.gz"
    BASE_URL="https://github.com/${REPO}/releases/download/${VERSION}"
  elif [[ "${SOURCE}" == "cnb" ]]; then
    if [[ -z "${VERSION}" ]]; then
      echo "Error: --version <vX.Y.Z> is required when using --source cnb" >&2
      exit 1
    fi
    ASSET="velogate-${VERSION}-linux-${ARCH}.tar.gz"
    BASE_URL="https://cnb.cool/${REPO}/-/releases/download/${VERSION}"
  else
    echo "Error: --source must be cnb or github" >&2
    exit 1
  fi

  TARBALL="${TMP_DIR}/${ASSET}"
  SHA_FILE="${TMP_DIR}/${ASSET}.sha256"
  echo "[1/6] Downloading ${BASE_URL}/${ASSET}..."
  curl -fL --retry 3 "${BASE_URL}/${ASSET}" -o "${TARBALL}"
  if curl -fsSL "${BASE_URL}/${ASSET}.sha256" -o "${SHA_FILE}" 2>/dev/null; then
    echo "      Verifying SHA-256 checksum..."
    (cd "${TMP_DIR}" && sha256sum -c "$(basename "${SHA_FILE}")")
  else
    echo "      Warning: .sha256 checksum file not found at release URL, continuing."
  fi
else
  echo "[1/6] Using local tarball ${TARBALL}..."
fi

echo "[2/6] Extracting release archive..."
tar -xzf "${TARBALL}" -C "${TMP_DIR}"
BIN_PATH="$(find "${TMP_DIR}" -maxdepth 3 -type f -name velogate | head -n 1)"
DEPLOY_DIR="$(find "${TMP_DIR}" -maxdepth 3 -type d -name deploy | head -n 1 || true)"
[[ -n "${BIN_PATH}" ]] || { echo "Error: velogate binary not found inside tarball" >&2; exit 1; }

echo "[3/6] Installing /usr/local/bin/velogate and system user..."
install -m 0755 "${BIN_PATH}" /usr/local/bin/velogate
if ! id -u velogate >/dev/null 2>&1; then
  useradd --system --no-create-home --shell /usr/sbin/nologin velogate
fi
install -d -m 0750 -o velogate -g velogate /etc/velogate /var/lib/velogate /var/lib/velogate-hub

echo "[4/6] Installing systemd units & example configs (preserving existing configs)..."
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
      ;;
  esac

  if [[ "${APPLY_SYSCTL}" -eq 1 && -f "${DEPLOY_DIR}/99-velogate.conf" ]]; then
    install -m 0644 "${DEPLOY_DIR}/99-velogate.conf" /etc/sysctl.d/99-velogate.conf
    sysctl --system >/dev/null 2>&1 || true
    echo "[5/6] Applied /etc/sysctl.d/99-velogate.conf (BBR/fq/16MiB buffers)."
  else
    echo "[5/6] Skipped sysctl tuning."
  fi
fi

systemctl daemon-reload

echo "[6/6] Running host kernel & network diagnostics (velogate doctor)..."
/usr/local/bin/velogate --version
/usr/local/bin/velogate doctor || true

cat <<EOF

Install complete (role=${ROLE}). Next steps:
  - Origin: edit /etc/velogate/origin.toml -> sudo systemctl enable --now velogate-origin
  - Edge:   edit /etc/velogate/edge-18080.toml -> sudo systemctl enable --now velogate-edge@18080
  - Upgrade Edge with zero downtime: sudo velogate-ab-switch /etc/nginx/conf.d/velogate.conf
EOF
