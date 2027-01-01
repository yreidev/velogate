# 生产环境双 VPS 部署与 Release 发布指南

本文档提供 **贵线前置 Edge VPS + 不限流源站 Origin VPS** 的完整生产部署清单、端口/防火墙规划、Nginx 与 `systemd` 硬隔离配置、A/B 零中断热升级流程，以及 **CNB + GitHub 双平台自动化多架构 Release 流程**。

---

## 1. 生产拓扑与端口规划

```mermaid
flowchart LR
    Client["AI 客户端 (Claude Code / Codex / OpenAI SDK)"]
    Admin["运维浏览器"]

    subgraph EdgeVPS["贵线前置 VPS (CN2 GIA / BBTEC / 1~2 GiB)"]
        EdgeNginx["前置原有 Nginx (:443 TLS/H2/WAF)"]
        EdgeVG["velogate edge (127.0.0.1:18080 / 18081)"]
        EdgeNginx -->|"AI 路由 (gzip off, buffering off)"| EdgeVG
    end

    subgraph OriginVPS["不限流普通线源站 VPS (4+ GiB)"]
        OriginVG["velogate origin (:9443 TLS/H2 + :9444 UDP QUIC)"]
        PanelVG["内嵌 Panel (127.0.0.1:9090, SQLite WAL)"]
        OriginNginx["源站现有 Nginx (:443 panel.example.com)"]
        AiGW["本机 AI 业务网关 (127.0.0.1:3000)"]
        OriginVG -->|"明文还原验真后转发"| AiGW
        OriginNginx -->|"HTTPS + WSS"| PanelVG
    end

    Client -->|"HTTPS :443"| EdgeNginx
    EdgeVG -->|"origin-link QUIC :9444 / H2 :9443 (省 95%~99%)"| OriginVG
    EdgeVG <-->|"WSS :443 (60s 预聚合 + 按需拉流)"| OriginNginx
    Admin -->|"HTTPS :443"| OriginNginx
```

### 防火墙放行清单

| 机器 | 端口/协议 | 来源限制 | 用途 |
|---|---|---|---|
| **Origin VPS** | `443/tcp` | 公网（建议挂 Cloudflare 或 IP 限制） | 源站现有业务 + Panel WebUI (`panel.example.com`) + WSS 控制面 |
| **Origin VPS** | `9443/tcp` | **仅放行前置 Edge IP** | Origin 独立 TLS 数据面（HTTP/1.1 + `origin_link_h2`）；若复用源站 443 可不开 |
| **Origin VPS** | `9444/udp` | **仅放行前置 Edge IP** | M3 QUIC `origin_link_quic` 复用长隧道（弱网跨洋强烈推荐） |
| **Edge VPS** | `443/tcp` | 公网 | 前置原有 Nginx（对外完全透明，不新增公网端口） |
| **本机回环** | `18080` / `18081` / `9090` | 仅 `127.0.0.1` | Edge A/B 双槽位、Panel 内嵌服务（严禁暴露公网） |

---

## 2. 仓库内生产配置资产一览

所有模板位于 `deploy/` 目录，并会随 Release 压缩包自动打包分发：

| 文件 | 部署节点 | 作用 |
|---|---|---|
| `deploy/install.sh` | Origin / Edge | 一键从 CNB 或 GitHub（支持私有仓库 `--token`/`CNB_TOKEN`/`GITHUB_TOKEN`）拉取二进制，自动检测宿主机 glibc/musl（`--check-compat`、`--libc <auto|gnu|musl>`），校验 SHA-256 与静态/动态链接兼容性后安装 `velogate` 用户、systemd 与 sysctl 并跑 `velogate doctor` |
| `deploy/origin.example.toml` | Origin VPS | 主源站 + 内嵌 Panel 生产配置模板（TLS/H2 + QUIC `9444` + 大内存三层缓存 + 多 Host 路由） |
| `deploy/edge.example.toml` | Edge VPS | 贵线前置生产配置模板（单/双向计费 + `origin-link` + 多源站池 + FastCDC + SSE 微批） |
| `deploy/nginx-origin-panel.conf` | Origin VPS | 暴露 Panel HTTPS 与 WSS（`/control/ws`、`/api/live/ws`），含可选复用 443 回源片段 |
| `deploy/nginx-edge-ai.conf` | Edge VPS | 贵线前置 Nginx 黄金配置（A/B `18080/18081`、显式禁缓存/禁重试/禁 gzip、8m 上传缓冲、900s 超时） |
| `deploy/velogate-origin.service` | Origin VPS | 非 root 最小权限 `systemd` 单元（`ProtectSystem=strict`） |
| `deploy/velogate-edge@.service` | Edge VPS | A/B 双槽位 `systemd` 模板（`MemoryMax=512M`、`CPUQuota=60%`、`LimitNOFILE=65535`） |
| `deploy/velogate-panel.service` | 独立主控机 | 可选：将 Panel 拆机独立部署时的 `systemd` 单元 |
| `deploy/99-velogate.conf` | 双端 VPS | 内核网络栈调优（`bbr` + `fq` + `tcp_timestamps=1` + `16 MiB` 收发缓冲） |
| `deploy/ab-switch.sh` | Edge VPS | `18080 <-> 18081` 零中断热切换升级脚本（安装为 `/usr/local/bin/velogate-ab-switch`，自动同步 `systemd enable/disable` 防宿主机重启错槽） |
| `deploy/velogate-updater.{sh,service,path}` | Origin / Edge / Panel | 最小权限零 SSH 远程升级器（由 `systemd.path` 触发，本地固化 `/etc/velogate/updater.conf`，双端校验 SHA-256 + 预检 + 自动 `.prev` 备份与故障回滚） |

---

## 3. 分步上线流程（双 VPS）

### 第一步：部署不限流源站 VPS（Origin + Panel）

1. **生成全局共享密钥**（Origin 与所有 Edge 共用）：
   ```bash
   openssl rand -hex 32
   ```
2. **上线前体检宿主机兼容性，并拉取 Release 安装 Origin**（支持公/私有仓库与自动 `musl` 静态包选择）：
   > **glibc / musl 说明**：CNB 默认容器基于 Debian 13（`gnu` 包要求 `GLIBC_2.38+`）。在 Debian 12（glibc 2.36）、Ubuntu 22.04（glibc 2.35）、CentOS 7/8 或 Alpine 上，`install.sh` 的 `--libc auto` 会自动选择零动态库依赖的 **`-musl` 全静态包**（并在覆盖 `/usr/local/bin/velogate` 前预检 `ldd`/`--version`）。
   ```bash
   # 先免 root 检查宿主机架构、glibc 版本及推荐安装包（可先下载 install.sh 或从仓库拷贝）
   bash install.sh --check-compat

   # 方式 A：从 GitHub 公开仓库安装（默认推荐，--version latest 自动解析最新版与 gnu/musl）
   curl -fsSL https://github.com/yreidev/velogate/releases/latest/download/install.sh \
     | sudo -E bash -s -- --role origin --version latest --source github --repo yreidev/velogate

   # 方式 B：从 CNB 镜像/私有仓库安装（支持 --token 或环境变量 CNB_TOKEN）
   export CNB_TOKEN="<你的 CNB 访问令牌>"
   curl -fsSL -H "Authorization: Bearer ${CNB_TOKEN}" \
     "https://api.cnb.cool/June-Ink/velogate/-/releases/download/v0.3.1/install.sh" \
     -o install.sh
   sudo -E bash install.sh --role origin --version latest --source cnb --repo June-Ink/velogate

   # 方式 C：强制使用全静态 musl 包（或离线 --tarball 安装）
   sudo -E bash install.sh --role origin --version latest --libc musl --source github --repo yreidev/velogate
   ```
3. **编辑 `/etc/velogate/origin.toml`**：
   - 填入 `shared_secret`、`default_upstream`（本机 AI 网关地址，如 `http://127.0.0.1:3000`）；
   - 配置 `tls_cert_path` / `tls_key_path`（确保 `velogate` 用户可读，如复制到 `/etc/velogate/certs/` 并 `chown velogate:velogate`）；
   - 设置 `[panel]` 下的 `public_hub_url = "https://panel.example.com"` 与 `public_origin_url = "https://origin-us.example.com:9443"`。
4. **配置源站 Nginx 反向代理 Panel**：
   - 参考 `deploy/nginx-origin-panel.conf` 将 `panel.example.com` 反代到 `127.0.0.1:9090`（务必保留 `/control/ws` 与 `/api/live/ws` 的 WebSocket Upgrade 头），执行 `sudo nginx -t && sudo nginx -s reload`。
5. **启动并查看初始管理员密码**：
   ```bash
   sudo systemctl enable --now velogate-origin
   sudo journalctl -u velogate-origin -n 40 --no-pager
   curl -fsS http://127.0.0.1:9090/healthz
   ```
6. 打开浏览器访问 `https://panel.example.com` 登录控制台，进入「**节点管理 → 一键接入前置节点**」，为你的贵线前置机生成一次性 `Bootstrap Token` 与 `edge.toml`。

---

### 第二步：部署贵线前置 VPS（Edge）

1. **安装 Edge 二进制、systemd 模板与内核调优**（私有仓同样透传 `CNB_TOKEN` / `GITHUB_TOKEN`，`--libc auto` 自动匹配 `musl` 静态包）：
   ```bash
   curl -fsSL https://github.com/yreidev/velogate/releases/latest/download/install.sh \
     | sudo -E bash -s -- --role edge --version latest --source github --repo yreidev/velogate
   ```
2. **确认外网网卡名并编辑 `/etc/velogate/edge-18080.toml`**：
   ```bash
   ip -o link show | awk -F': ' '{print $2}'
   ```
   - 设置 `wan_iface` 为实际外网网卡（如 `eth0`/`ens3`）；
   - 按机房计费方式设置 `billing_mode = "out_only"` 或 `"bidirectional"`；
   - 填入上一步生成的 `bootstrap_token`、`shared_secret` 及回源模式（推荐 `transport = "origin_link_quic"` + `quic_addr = "origin-us.example.com:9444"`；若经源站 Nginx 443 回源则用 `transport = "http1"` 或 `"origin_link_h2"`）。
   - 同时复制一份到 `/etc/velogate/edge-18081.toml` 并将 `[listen].addr` 改为 `127.0.0.1:18081`，为后续 A/B 零中断升级做好准备。
3. **启动 Edge 槽位 A 并验证上线**：
   ```bash
   sudo systemctl enable --now velogate-edge@18080
   curl -fsS http://127.0.0.1:18080/healthz
   ```
   回到 `https://panel.example.com`「节点管理」页，确认节点显示 **在线**、RSS `< 25 MiB`、心跳正常。
4. **切入前置 Nginx AI 路由**：
   - 将 `deploy/nginx-edge-ai.conf`（或运行 `velogate nginx-snippet` 的输出）接入前置机 AI 站点配置中，只接管 `^/(v1|v1beta)(/|$)`；
   - 执行 `sudo nginx -t && sudo nginx -s reload`；
   - 打开 Panel「实时诊断」页发送一条测试请求，核验 `x-vg-delta+zstd` / `x-vg-cdc+zstd`、`TCP_INFO` 连接复用与 6 段耗时瀑布。

---

## 4. 前置硬件档位推荐与 `systemd` 硬隔离

针对同机混跑其它网络服务的低配贵线机，推荐按以下档位配置：

| 前置机器规格 | `compress_concurrency` | `base_cache_mb` | `max_window_log` | `systemd` 建议硬边界 |
|---|---:|---:|---:|---|
| `1 vCPU / 512M`（极小内存） | `1` | `96` | `22`（4 MB） | `MemoryMax=384M`、`CPUQuota=50%` |
| `1~2 vCPU / 1~2 GiB`（混跑） | `1~2` | `192`（2 GiB 充裕可升 `384`） | `22`（4 MB） | `MemoryMax=512M`（配 `384M` 缓存须同步升至 `MemoryMax=1024M`）、`CPUQuota=60%` |
| `2 vCPU / 2~4 GiB` | `2~3` | `256~512` | `23`（8 MB） | `MemoryMax=1G` |
| `4+ vCPU / 4+ GiB`（专机） | `4` | `512~1024` | `24`（16 MB） | `MemoryMax=2G` |

> **双端缓存配比经验**：Edge `BaseCache` 以 LZ4 压缩态存储（膨胀比约 `3×~5×`），Origin 默认存未压缩明文骨架；建议 Origin `base_cache_mb` 不低于 Edge `base_cache_mb` 的 **`6×~10×`**（例如 Edge `384 MiB` 时 Origin 配 `2048~4096 MiB`），避免高峰期 Origin 提前淘汰触发 `409 missing-base`。可随时在任意机器执行 `velogate doctor` 自动检测内核参数（BBR/fq/buffer/nofile）并获取推荐档位。

---

## 5. 零 SSH 远程一键升级（WebUI OTA）与手动 A/B 热升级

### 5.1 控制台零 SSH 一键升级（推荐，`v0.3.0+`）

使用 `v0.3.0+` 版 `install.sh` 安装或更新一次节点后，会自动在宿主机配置最小权限升级器：
- `/usr/local/bin/velogate-updater` + `velogate-updater.{service,path}`（由 `systemd.path` 监听 `upgrade/request.json`）；
- `/etc/velogate/updater.conf`（`root` 只读配置，记录 `ROLE`、`STATE_DIR` 与前置机 `EDGE_NGINX_CONF`）。

升级安全边界：
1. `velogate` 主进程继续以非特权 `velogate` 用户与 `ProtectSystem=strict` 沙箱运行；
2. 面板只下发经过严格校验的语义化版本号（`vX.Y.Z`），严禁下发自定义 URL 或任意 Shell 命令；发布源与仓库固定在本地 `edge.toml`（`[upgrade]`）与 `origin.toml`/`panel.toml`（`release_source` / `release_repo`）；
3. 节点下载后与 `velogate-updater` 执行双重 SHA-256 校验及 `velogate --version` 预检，自动备份 `/usr/local/bin/velogate.prev`；
4. Edge 自动调用 `velogate-ab-switch` 零中断切换 `18080 <-> 18081` 槽位（单槽环境自动优雅重启），Origin/Panel 优雅排水重启；任意健康检查失败即自动回滚至 `.prev`，也可在 WebUI「**节点与升级**」页一键手动回滚。

### 5.2 手动 A/B 双端口零中断热升级流程

升级前置机二进制时无需中断任何正在输出的长 SSE 对话：

```bash
# 1. 更新 /usr/local/bin/velogate（不会重启正在运行的当前槽位）
export CNB_TOKEN="<你的 CNB 访问令牌>"
curl -fsSL https://github.com/yreidev/velogate/releases/latest/download/install.sh \
  | sudo -E bash -s -- --role edge --version latest --source github --repo yreidev/velogate --no-sysctl

# 2. 自动拉起备用槽 -> 校验 /healthz -> 热切 Nginx upstream -> 同步 systemd enable/disable -> 排空旧槽 15s 后优雅停机
sudo velogate-ab-switch /etc/nginx/conf.d/velogate-upstream.conf
```

---

## 6. GitHub + CNB 双平台自动化 Release 发布流程

仓库已内置统一打包脚本 `scripts/package-release.sh` 与双平台发布流水线：
- **CNB Release（`.cnb.yml` → `$: tag_push`）**：在 `cnb:arch:amd64`（16 核）与 `cnb:arch:arm64:v8`（8 核）原生双架构并发构建前端 + `gnu` / `musl` 双形态单二进制（`scripts/package-release.sh` 内置 `readelf`/`ldd` 零动态库强门禁），自动调用 `git:release` 创建 Release 并通过 `cnbcool/attachments` 挂载：
  - `velogate-vX.Y.Z-linux-amd64.tar.gz` + `.sha256`（glibc）
  - `velogate-vX.Y.Z-linux-amd64-musl.tar.gz` + `.sha256`（**100% 静态无 glibc 依赖，通用全发行版**）
  - `velogate-vX.Y.Z-linux-arm64.tar.gz` + `.sha256`（glibc）
  - `velogate-vX.Y.Z-linux-arm64-musl.tar.gz` + `.sha256`（**100% 静态无 glibc 依赖，通用全发行版**）
  - `install.sh`
- **GitHub Releases（`.github/workflows/release.yml`）**：在原生 `ubuntu-22.04`（`amd64`）与 `ubuntu-22.04-arm`（`arm64`）同步产出上述 4 组 `gnu` + `musl` 产物，自动合并生成 `SHA256SUMS.txt` 并由 `softprops/action-gh-release@v2` 自动生成 Release Notes 发布。
- **GitHub CI（`.github/workflows/ci.yml`）**：每次推送 `main` 或提 PR 自动校验 `web/` 构建、`cargo fmt --check`、`cargo clippy -- -D warnings` 与 `cargo test --workspace`。

### 标准发版命令（同步触发双平台构建）

```bash
# 1. 确认工作区干净且版本号（Cargo.toml / CHANGELOG.md）已更新
git status

# 2. 打带注释的语义化标签
git tag -a v0.1.7 -m "Release v0.1.7"

# 3. 推送到 CNB（自动触发 CNB 双架构 Release）
git push origin main --follow-tags

# 4. 如已绑定 GitHub 镜像远端（例如 git remote add github git@github.com:<owner>/velogate.git）
git push github main --follow-tags
```

> 也可以在 GitHub Actions 页面手动触发 `Release` workflow（`workflow_dispatch`）指定标签名进行重打或预发测试。
