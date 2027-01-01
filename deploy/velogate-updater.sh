#!/usr/bin/env bash
set -euo pipefail

# VeloGate Minimal-Privilege Host Updater (triggered by velogate-updater.path)
# Security boundaries:
#   - Never accepts download URLs or arbitrary shell commands from request.json.
#   - Re-verifies exact SHA-256 of the staged release tarball before extracting.
#   - Runs binary runtime preflight (`--version`) before touching /usr/local/bin/velogate.
#   - Automatically backs up /usr/local/bin/velogate.prev and rolls back on health failure.

CONFIG_FILE="/etc/velogate/updater.conf"
if [[ ! -f "${CONFIG_FILE}" ]]; then
  echo "ERROR: missing ${CONFIG_FILE}" >&2
  exit 1
fi

# Parse key=value config safely without sourcing arbitrary shell code
ROLE=""
STATE_DIR=""
EDGE_NGINX_CONF=""
while IFS='=' read -r k v; do
  k="${k%%#*}"
  k="${k#"${k%%[![:space:]]*}"}"
  k="${k%"${k##*[![:space:]]}"}"
  v="${v%%#*}"
  v="${v#"${v%%[![:space:]]*}"}"
  v="${v%"${v##*[![:space:]]}"}"
  v="${v#\"}"
  v="${v%\"}"
  v="${v#\'}"
  v="${v%\'}"
  case "${k}" in
    ROLE) ROLE="${v}" ;;
    STATE_DIR) STATE_DIR="${v}" ;;
    EDGE_NGINX_CONF) EDGE_NGINX_CONF="${v}" ;;
  esac
done < "${CONFIG_FILE}"

if [[ -z "${ROLE}" || -z "${STATE_DIR}" ]]; then
  echo "ERROR: ROLE and STATE_DIR must be set in ${CONFIG_FILE}" >&2
  exit 1
fi

UPGRADE_DIR="${STATE_DIR}/upgrade"
REQ_FILE="${UPGRADE_DIR}/request.json"
WORK_REQ="${UPGRADE_DIR}/request.inprogress.json"
RESULT_FILE="${UPGRADE_DIR}/result.json"

if [[ ! -f "${REQ_FILE}" ]]; then
  exit 0
fi

mv -f "${REQ_FILE}" "${WORK_REQ}"
TMP_DIR="$(mktemp -d)"
cleanup() {
  rm -rf "${TMP_DIR}" "${WORK_REQ}"
}
trap cleanup EXIT

write_result() {
  local job_id="$1"
  local target_ver="$2"
  local phase="$3"
  local msg="$4"
  local ts_ms
  ts_ms="$(date +%s)000"
  local tmp_res="${UPGRADE_DIR}/result.json.tmp"
  if command -v python3 >/dev/null 2>&1; then
    python3 - "${job_id}" "${target_ver}" "${phase}" "${msg}" "${ts_ms}" "${tmp_res}" <<'PY'
import json, sys
with open(sys.argv[6], "w", encoding="utf-8") as f:
    json.dump({
        "job_id": sys.argv[1],
        "target_version": sys.argv[2],
        "phase": sys.argv[3],
        "message": sys.argv[4],
        "ts_ms": int(sys.argv[5]),
    }, f)
PY
  else
    local esc_msg="${msg//\"/\'}"
    printf '{"job_id":"%s","target_version":"%s","phase":"%s","message":"%s","ts_ms":%s}\n' \
      "${job_id}" "${target_ver}" "${phase}" "${esc_msg}" "${ts_ms}" > "${tmp_res}"
  fi
  chown velogate:velogate "${tmp_res}" 2>/dev/null || true
  chmod 0640 "${tmp_res}" 2>/dev/null || true
  mv -f "${tmp_res}" "${RESULT_FILE}"
}

parse_json_field() {
  local file="$1"
  local key="$2"
  if command -v python3 >/dev/null 2>&1; then
    python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); v=d.get(sys.argv[2],""); print("" if v is None else v)' "${file}" "${key}" 2>/dev/null || true
  else
    sed -n "s/.*\"${key}\"[[:space:]]*:[[:space:]]*\"\([^\"]*\)\".*/\1/p" "${file}" | head -n 1
  fi
}

ACTION="$(parse_json_field "${WORK_REQ}" action)"
JOB_ID="$(parse_json_field "${WORK_REQ}" job_id)"
TARGET_VERSION="$(parse_json_field "${WORK_REQ}" target_version)"
TARBALL_NAME="$(parse_json_field "${WORK_REQ}" tarball)"
EXPECTED_SHA="$(parse_json_field "${WORK_REQ}" expected_sha256)"

apply_role_switch() {
  local i
  case "${ROLE}" in
    edge)
      if [[ -n "${EDGE_NGINX_CONF}" && -f "${EDGE_NGINX_CONF}" && -x /usr/local/bin/velogate-ab-switch \
         && -f /etc/velogate/edge-18080.toml && -f /etc/velogate/edge-18081.toml ]]; then
        /usr/local/bin/velogate-ab-switch "${EDGE_NGINX_CONF}"
      else
        local active_unit
        active_unit="$(systemctl list-units --type=service --state=running --no-legend 'velogate-edge@*.service' | awk '{print $1}' | head -n 1 || true)"
        if [[ -n "${active_unit}" ]]; then
          systemctl restart "${active_unit}"
        else
          systemctl restart velogate-edge@18080.service
        fi
        sleep 2
        systemctl is-active --quiet "${active_unit:-velogate-edge@18080.service}"
      fi
      ;;
    origin)
      systemctl restart velogate-origin.service
      for ((i = 0; i < 20; i++)); do
        if systemctl is-active --quiet velogate-origin.service; then
          if curl -fsS http://127.0.0.1:9090/healthz >/dev/null 2>&1 || ! ss -tln 2>/dev/null | grep -q ':9090 '; then
            return 0
          fi
        fi
        sleep 0.5
      done
      systemctl is-active --quiet velogate-origin.service
      ;;
    panel)
      systemctl restart velogate-panel.service
      for ((i = 0; i < 20; i++)); do
        if curl -fsS http://127.0.0.1:9090/healthz >/dev/null 2>&1; then
          return 0
        fi
        sleep 0.5
      done
      return 1
      ;;
    *)
      echo "ERROR: unsupported ROLE=${ROLE}" >&2
      return 1
      ;;
  esac
}

if [[ "${ACTION}" == "rollback" ]]; then
  if [[ ! -x /usr/local/bin/velogate.prev ]]; then
    write_result "${JOB_ID}" "prev" "failed" "未找到上一版本备份 /usr/local/bin/velogate.prev"
    exit 1
  fi
  PREV_VER="$(/usr/local/bin/velogate.prev --version 2>&1 | awk '{print $2}' || true)"
  if [[ -z "${PREV_VER}" ]]; then
    write_result "${JOB_ID}" "prev" "failed" "备份文件 velogate.prev 预检失败"
    exit 1
  fi
  cp -p /usr/local/bin/velogate.prev /usr/local/bin/velogate.rollback.tmp
  mv -f /usr/local/bin/velogate.rollback.tmp /usr/local/bin/velogate
  if apply_role_switch; then
    write_result "${JOB_ID}" "v${PREV_VER}" "rolled_back" "已成功回滚至 v${PREV_VER}"
    exit 0
  else
    write_result "${JOB_ID}" "v${PREV_VER}" "failed" "回滚切服失败，请检查本机 systemd 日志"
    exit 1
  fi
fi

if [[ "${ACTION}" != "upgrade" ]]; then
  write_result "${JOB_ID}" "${TARGET_VERSION}" "failed" "非法升级动作: ${ACTION}"
  exit 1
fi

if [[ ! "${TARGET_VERSION}" =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-[A-Za-z0-9.-]+)?$ ]]; then
  write_result "${JOB_ID}" "${TARGET_VERSION}" "failed" "版本号格式非法"
  exit 1
fi

if [[ ! "${TARBALL_NAME}" =~ ^velogate-v[0-9]+\.[0-9]+\.[0-9]+(-[A-Za-z0-9.-]+)?-linux-(amd64|arm64)(-musl)?\.tar\.gz$ ]]; then
  write_result "${JOB_ID}" "${TARGET_VERSION}" "failed" "安装包文件名格式非法"
  exit 1
fi

if [[ ! "${EXPECTED_SHA}" =~ ^[0-9a-f]{64}$ ]]; then
  write_result "${JOB_ID}" "${TARGET_VERSION}" "failed" "SHA-256 校验值格式非法"
  exit 1
fi

STAGED_TARBALL="${UPGRADE_DIR}/staging/${TARBALL_NAME}"
if [[ ! -f "${STAGED_TARBALL}" ]]; then
  write_result "${JOB_ID}" "${TARGET_VERSION}" "failed" "未找到暂存安装包 ${TARBALL_NAME}"
  exit 1
fi

ACTUAL_SHA="$(sha256sum "${STAGED_TARBALL}" | awk '{print $1}')"
if [[ "${ACTUAL_SHA}" != "${EXPECTED_SHA}" ]]; then
  write_result "${JOB_ID}" "${TARGET_VERSION}" "failed" "SHA-256 二次校验不匹配，已拒绝安装"
  exit 1
fi

tar -xzf "${STAGED_TARBALL}" -C "${TMP_DIR}"
NEW_BIN="$(find "${TMP_DIR}" -maxdepth 3 -type f -name velogate | head -n 1 || true)"
NEW_DEPLOY="$(find "${TMP_DIR}" -maxdepth 3 -type d -name deploy | head -n 1 || true)"
if [[ -z "${NEW_BIN}" || ! -f "${NEW_BIN}" ]]; then
  write_result "${JOB_ID}" "${TARGET_VERSION}" "failed" "安装包内未找到 velogate 二进制"
  exit 1
fi
chmod 0755 "${NEW_BIN}"

VER_OUT="$("${NEW_BIN}" --version 2>&1 || true)"
EXPECT_VER="velogate ${TARGET_VERSION#v}"
if [[ "${VER_OUT}" != "${EXPECT_VER}" ]]; then
  write_result "${JOB_ID}" "${TARGET_VERSION}" "failed" "新版本预检失败: 输出 '${VER_OUT}'，预期 '${EXPECT_VER}'"
  exit 1
fi

# Atomic backup + install
if [[ -x /usr/local/bin/velogate ]]; then
  cp -p /usr/local/bin/velogate /usr/local/bin/velogate.prev
fi
install -m 0755 "${NEW_BIN}" /usr/local/bin/velogate.new
mv -f /usr/local/bin/velogate.new /usr/local/bin/velogate

if [[ -n "${NEW_DEPLOY}" && -f "${NEW_DEPLOY}/ab-switch.sh" ]]; then
  install -m 0755 "${NEW_DEPLOY}/ab-switch.sh" /usr/local/bin/velogate-ab-switch
fi
if [[ -n "${NEW_DEPLOY}" && -f "${NEW_DEPLOY}/velogate-updater.sh" ]]; then
  install -m 0755 "${NEW_DEPLOY}/velogate-updater.sh" /usr/local/bin/velogate-updater.new
  mv -f /usr/local/bin/velogate-updater.new /usr/local/bin/velogate-updater
fi

if apply_role_switch; then
  rm -f "${STAGED_TARBALL}" "${STAGED_TARBALL}.sha256"
  write_result "${JOB_ID}" "${TARGET_VERSION}" "completed" "已无中断升级至 ${TARGET_VERSION}"
  exit 0
else
  # Automatic rollback on failed switch/health check
  if [[ -x /usr/local/bin/velogate.prev ]]; then
    cp -p /usr/local/bin/velogate.prev /usr/local/bin/velogate.rollback.tmp
    mv -f /usr/local/bin/velogate.rollback.tmp /usr/local/bin/velogate
    apply_role_switch || true
  fi
  write_result "${JOB_ID}" "${TARGET_VERSION}" "rolled_back" "升级切服或健康检查失败，已自动回滚至上一版本"
  exit 1
fi
