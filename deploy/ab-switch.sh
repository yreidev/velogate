#!/usr/bin/env bash
set -euo pipefail

# VeloGate Edge A/B 双端口（18080 <-> 18081）零中断热升级脚本
# 用法：sudo ./ab-switch.sh /etc/nginx/conf.d/velogate.conf
# 可选环境变量：DRAIN_TIMEOUT=120（等待旧槽在途 SSE/请求排空的最长秒数）

NGINX_CONF="${1:?Usage: $0 <nginx-conf-path>}"
DRAIN_TIMEOUT="${DRAIN_TIMEOUT:-120}"

if [[ ! -f "${NGINX_CONF}" ]]; then
  echo "ERROR: Nginx config not found: ${NGINX_CONF}" >&2
  exit 1
fi

# 优先以 Nginx 现网指向为准识别活跃槽，避免上次半失败导致两个槽都在跑时误杀现网槽位
DETECTED_PORT="$(grep -Eo 'server[[:space:]]+127\.0\.0\.1:(18080|18081)\b' "${NGINX_CONF}" | head -n1 | grep -Eo '1808[01]' || true)"
if [[ "${DETECTED_PORT}" == "18080" ]]; then
  ACTIVE_PORT=18080
  NEXT_PORT=18081
elif [[ "${DETECTED_PORT}" == "18081" ]]; then
  ACTIVE_PORT=18081
  NEXT_PORT=18080
else
  echo "ERROR: Could not find 'server 127.0.0.1:18080' or ':18081' in ${NGINX_CONF}; aborting safely." >&2
  exit 1
fi

if [[ ! -f "/etc/velogate/edge-${NEXT_PORT}.toml" ]]; then
  echo "ERROR: Standby config /etc/velogate/edge-${NEXT_PORT}.toml not found; create it before switching." >&2
  exit 1
fi

echo "[1/6] Starting standby slot velogate-edge@${NEXT_PORT}.service (current active: ${ACTIVE_PORT})..."
systemctl restart "velogate-edge@${NEXT_PORT}.service"

echo "[2/6] Waiting for http://127.0.0.1:${NEXT_PORT}/healthz..."
for _ in $(seq 1 30); do
  if curl -fsS "http://127.0.0.1:${NEXT_PORT}/healthz" >/dev/null 2>&1; then
    break
  fi
  sleep 0.5
done
curl -fsS "http://127.0.0.1:${NEXT_PORT}/healthz" >/dev/null

echo "[3/6] Validating & atomically switching Nginx upstream to 127.0.0.1:${NEXT_PORT}..."
BACKUP_CONF="$(mktemp "${NGINX_CONF}.bak.XXXXXX")"
STAGED_CONF="$(mktemp "${NGINX_CONF}.new.XXXXXX")"
cleanup() {
  rm -f "${STAGED_CONF}" "${BACKUP_CONF}"
}
trap cleanup EXIT

cp -p "${NGINX_CONF}" "${BACKUP_CONF}"
cp -p "${NGINX_CONF}" "${STAGED_CONF}"
sed -E "s/(server[[:space:]]+127\.0\.0\.1:)${ACTIVE_PORT}([^0-9]|\$)/\1${NEXT_PORT}\2/g" "${NGINX_CONF}" > "${STAGED_CONF}"

if cmp -s "${NGINX_CONF}" "${STAGED_CONF}"; then
  echo "ERROR: Upstream substitution made no change in ${NGINX_CONF}; refusing to stop active slot ${ACTIVE_PORT}." >&2
  exit 1
fi

mv -f "${STAGED_CONF}" "${NGINX_CONF}"
if ! nginx -t; then
  echo "ERROR: nginx -t failed; restoring original ${NGINX_CONF} and keeping ${ACTIVE_PORT} active." >&2
  cp -p "${BACKUP_CONF}" "${NGINX_CONF}"
  exit 1
fi
nginx -s reload

echo "[4/6] Syncing systemd boot enablement (enable ${NEXT_PORT}, disable ${ACTIVE_PORT})..."
systemctl enable "velogate-edge@${NEXT_PORT}.service" >/dev/null 2>&1 || true
systemctl disable "velogate-edge@${ACTIVE_PORT}.service" >/dev/null 2>&1 || true

echo "[5/6] Draining active inflight streams on old slot ${ACTIVE_PORT} (up to ${DRAIN_TIMEOUT}s)..."
sleep 3
elapsed=3
while (( elapsed < DRAIN_TIMEOUT )); do
  inflight="$(curl -fsS "http://127.0.0.1:${ACTIVE_PORT}/metrics" 2>/dev/null | awk '/^velogate_edge_active_inflight / {print $2; exit}' || echo 0)"
  if [[ -z "${inflight}" || "${inflight}" == "0" ]]; then
    echo "  Old slot ${ACTIVE_PORT} reached 0 inflight requests after ${elapsed}s."
    break
  fi
  echo "  Waiting for ${inflight} inflight stream(s) on slot ${ACTIVE_PORT} (${elapsed}/${DRAIN_TIMEOUT}s)..."
  sleep 2
  elapsed=$((elapsed + 2))
done

echo "[6/6] Stopping old slot velogate-edge@${ACTIVE_PORT}.service..."
systemctl stop "velogate-edge@${ACTIVE_PORT}.service" || true
echo "Done. Active (and boot-enabled) slot is now 127.0.0.1:${NEXT_PORT}."
