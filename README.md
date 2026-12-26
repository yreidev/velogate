# VeloGate

**专注 AI API 网关的双端省流与精细传输优化系统** — 保留现网 Nginx，作为挂在 Nginx 后的单二进制双端专精引擎 + 内嵌 WebUI，实现去程 **50×~200×**（稳态可达上千倍）、回程 **6×~12×** 瘦身，原生兼容单向 OUT 与双向 IN+OUT 计费线路，并提供零偷流的真实账单级可观测性。

> 当前版本：**`v0.1.7` 生产可用**（M1 + M2 + M3 + M3.5 安全加固与 CCHP 级 WebUI 体验升级全部完成，双架构 `amd64`/`arm64` 的 `gnu + musl` 全静态发布，已完成真实双 VPS 全链路验证）。

## 真机实测表现（DMIT 1C/2G 双向计费 ↔ OVH 8C/32G，QUIC `origin-link`）

| 场景 | 实测结果 | 说明 |
|---|---|---|
| **多轮 Coding Agent 去程（Prefix Delta）** | 稳态 **`118.8×`**（单轮实测最高 **`1,284×`**） | `28,248 B → 22 B`，全文 `SHA-256` 逐字节无损验真 |
| **多模态高熵截图 L1 抠图去重** | **`2,342×`** | 512 KiB 随机截图重复发送近零出站，Edge 零原图常驻 |
| **冷启动全新会话（FastCDC 混合分块）** | **`22.2× ~ 106.0×`** | 跨新会话首轮共享 `system`/`tools` 即命中 |
| **真实 `gpt-6.2-sol` SSE 双向回程** | 回源 IN **`6.1× ~ 12.1×`** / 客端 OUT **`6.5× ~ 6.9×`** | `15 ms` 微批合包（帧数降 `4.2×~5.3×`）+ `zstd(sse-v1) → gzip` 实时转码 |
| **资源占用与重启高可用** | Edge RSS **`32~42 MiB`** / Origin 重启 **`233 ms` 零 502** | `SIGTERM` 优雅发 QUIC `CONNECTION_CLOSE` + Edge 自动重连重试 |

## 核心特性

- **保留现网 Nginx，零风险接入**：Nginx 继续负责 `:80/:443`、TLS/证书、WAF 与非 AI 站点；VeloGate Edge 作为本机旁路代理（`127.0.0.1:18080`）接管 AI 路由，支持 A/B 双端口（`18080`/`18081`）零中断热升级。
- **去程四级无损瘦身（L0–L3）**：
  - 强化版内容寻址附件抠图（兼容 `data:...;base64,`、JSON `\/` 转义与 `multipart/form-data`，Edge 零原文常驻）；
  - 内存安全型多基准 Zstd Prefix Delta（`CCtx/DCtx` 池化复用 + LZ4 压缩态 `BaseCache` + 无会话头 `xxh3` 聚类 + M3 FastCDC 混合分块）；
  - Fail-Closed 编码标识（`415`）+ `/__vg/capabilities` 探活降级、全文 `SHA-256` 验真与 `409` 无感自愈（支持 `missing-blob` / `missing-chunk` 精准补传）。
- **回程精细策略 & 单/双向计费通吃**：
  - 单一 `billing_mode`（`out_only` / `bidirectional`）原生兼容混合计费前置集群；
  - 默认安全 `gzip level 1 + Z_SYNC_FLUSH` 白名单基线、独立 `br`/`zstd` 实测白名单、API Key 秒级熔断、SSE 微批合包 + 心跳降频、静态字典 `sse-v1` 与双向 `zstd(sse-v1) → gzip` 实时流式转码。
- **`origin-link` 复用长隧道与多源站高可用**：
  - 支持 HTTP/2 与 QUIC（`quinn`）常驻复用隧道（单次握手鉴权、动态 Header 字典、异步 `AckBlobs`、`HasBlobs` 预探、优雅断链与零 502 自动重连）；
  - 多源站 HRW 一致性哈希与故障自动摘除恢复。
- **单二进制解耦部署 + 零偷流账单级 WebUI**：
  - 单文件全静态（`musl`）分发，支持 `edge` / `origin` / `origin --with-panel` / `panel` / `doctor` / `nginx-snippet`；
  - 结合外网网卡 `/proc/net/dev`、回源 Linux `TCP_INFO` 与 QUIC `quinn::Connection::stats()` 实测采集，支持 4 段双向计费、稳态压缩比与多服务宿主机整机网卡 TX 拆分；60s Zstd 预聚合上报，Live Inspector 按需拉流不偷吃贵线 OUT 流量。

## 架构速览

```mermaid
flowchart LR
    C1["贵线 AI 客户端"] -->|"HTTPS :443"| EdgeNginx["前置原有 Nginx (TLS / 证书 / 其它站点)"]
    EdgeNginx -->|"AI 路由 (gzip off, proxy_buffering off)"| EdgeVG["VeloGate Edge (127.0.0.1:18080)"]
    EdgeVG -->|"QUIC / H2 origin-link (省 95%~99%)"| OriginVG["VeloGate Origin (:9443 TLS / :9444 QUIC)"]
    OriginVG -->|"还原 + 全文 SHA-256 验真"| AiGW["本机业务网关 (New API / One API / 自研)"]
    AiGW -->|"回程流 (单向透传 / 双向 zstd(sse-v1) 预压)"| OriginVG
    OriginVG --> EdgeVG
    EdgeVG --> EdgeNginx
    EdgeVG -.->|"WSS 控制通道 (60s 预聚合 + 按需拉流)"| Panel["VeloGate Panel (SQLite WAL + 内嵌 WebUI)"]
```

## 快速上手

详见完整双 VPS 生产上线手册：[docs/DEPLOYMENT.md](docs/DEPLOYMENT.md)（含一键 `deploy/install.sh` 私有仓 Token / `musl` 静态包自动选择、Nginx 黄金片段、A/B 零中断热切与 `velogate doctor` 宿主机内核体检）。

## 文档导航

| 文档 | 内容说明 |
|---|---|
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | 系统总体架构、单二进制运行角色、Crate 模块划分与实测最优技术栈 |
| [docs/PROTOCOL.md](docs/PROTOCOL.md) | 去程 L0–L3 流水线、`X-VG-*` 协议头、`409` 自愈、回程单/双向矩阵与 `origin-link` 规范 |
| [docs/DEPLOYMENT.md](docs/DEPLOYMENT.md) | 双 VPS 部署手册、Nginx 黄金片段、A/B 热切、硬件档位、`systemd` 与双平台 Release 流程 |
| [docs/OBSERVABILITY.md](docs/OBSERVABILITY.md) | 4 段双向计费、`/proc/net/dev` + `TCP_INFO` / `quinn` 双协议流量卡、零偷流控制面与 4 页 WebUI |
| [ROADMAP.md](ROADMAP.md) | M1 -> M2 -> M3 -> M3.5 里程碑与真机验收记录 |
| [SECURITY.md](SECURITY.md) | 安全与稳定性硬边界检查清单及漏洞响应说明 |
| [CHANGELOG.md](CHANGELOG.md) | 各版本变更与发布记录 |

## 技术栈概览

- **后端 / 数据面**：Rust (`rustc 1.95+`) · `tokio` · `hyper 1.x` · `quinn` (QUIC) · `rustls` (`aws-lc-rs`) · `zstd`/`zstd-safe` · `fastcdc` · `lz4_flex` · `flate2` (`zlib-rs`) · `brotli` · `moka` (W-TinyLFU) · `mimalloc` · `axum` · `rusqlite` (bundled WAL) · `rust-embed`
- **前端 / WebUI**：React 19 · TypeScript · Vite 6 · Tailwind CSS v4 · HeroUI v3 Pro (`@heroui/react`) · Recharts（按需内嵌，总 gzip 约 `490 KB`）

## 开源协议

本项目基于 [Apache License 2.0](LICENSE) 开源。
