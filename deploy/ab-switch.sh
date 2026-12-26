#!/usr/bin/env bash
set -euo pipefail

# VeloGate Edge A/B 双端口（18080 <-> 18081）零中断热升级脚本
# 用法：sudo ./ab-switch.sh /etc/nginx/conf.d/velogate.conf

NGINX_CONF="${1:?Usage: $0 <nginx-conf-path>}"

if systemctl is-active --quiet velogate-edge@18080.service; then
  ACTIVE_PORT=18080
  NEXT_PORT=18081
else
  ACTIVE_PORT=18081
  NEXT_PORT=18080
fi

echo "[1/6] Starting standby slot velogate-edge@${NEXT_PORT}.service..."
systemctl restart "velogate-edge@${NEXT_PORT}.service"

echo "[2/6] Waiting for http://127.0.0.1:${NEXT_PORT}/healthz..."
for _ in $(seq 1 30); do
  if curl -fsS "http://127.0.0.1:${NEXT_PORT}/healthz" >/dev/null 2>&1; then
    break
  fi
  sleep 0.5
done
curl -fsS "http://127.0.0.1:${NEXT_PORT}/healthz" >/dev/null

echo "[3/6] Switching Nginx upstream to 127.0.0.1:${NEXT_PORT}..."
sed -i -E "s/server 127\.0\.0\.1:(18080|18081);/server 127.0.0.1:${NEXT_PORT};/g" "${NGINX_CONF}"
nginx -t
nginx -s reload

echo "[4/6] Syncing systemd boot enablement (enable ${NEXT_PORT}, disable ${ACTIVE_PORT})..."
systemctl enable "velogate-edge@${NEXT_PORT}.service" >/dev/null 2>&1 || true
systemctl disable "velogate-edge@${ACTIVE_PORT}.service" >/dev/null 2>&1 || true

echo "[5/6] Draining old slot velogate-edge@${ACTIVE_PORT}.service (15s)..."
sleep 15

echo "[6/6] Stopping old slot velogate-edge@${ACTIVE_PORT}.service..."
systemctl stop "velogate-edge@${ACTIVE_PORT}.service" || true
echo "Done. Active (and boot-enabled) slot is now 127.0.0.1:${NEXT_PORT}."
