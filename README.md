# VeloGate

**专注 AI API 网关的双端省流与精细传输优化系统** — 保留现网 Nginx，作为挂在 Nginx 后的单二进制双端专精引擎 + 轻量 WebUI，实现去程 **50×~200×**、回程 **5×~27×** 瘦身，原生兼容单向 OUT 与双向 IN+OUT 计费线路，并提供零偷流的真实账单级可观测性。

> 当前状态：**技术方案定稿（v3 务实版）**，即将进入 M1 核心引擎实现阶段。

## 核心特性

- **保留现网 Nginx，零风险接入**：Nginx 继续负责 `:80/:443`、TLS/证书、WAF 与非 AI 站点；VeloGate Edge 作为本机旁路代理（`127.0.0.1:18080`）接管 AI 路由，支持 A/B 双端口（`18080`/`18081`）零中断热升级。
- **去程四级无损瘦身（50×~200×）**：
  - 强化版内容寻址附件抠图（兼容 `data:...;base64,` 与 JSON `\/` 转义，Edge 零原文常驻）；
  - 内存安全型多基准 Zstd Prefix Delta（`CCtx/DCtx` 池化复用 + 动态封顶 `window_log` + 无会话头前缀指纹聚类 + M3 冷启动 FastCDC 公共块）；
  - Fail-Closed 编码标识（`415`）、端到端全文 `SHA-256` 验真与 `409` 无感自愈。
- **回程精细策略 & 单/双向计费通吃（5×~27×）**：
  - 单一 `billing_mode`（`out_only` / `bidirectional`）原生兼容混合计费前置集群；
  - 默认安全 `gzip level 1 + Z_SYNC_FLUSH` 白名单基线（防止 `br`/`zstd` 流式假死），支持 API Key 秒级熔断禁压与 M3 SSE 微批合包。
- **单二进制解耦部署 + 零偷流观测 WebUI**：
  - Rust 数据面 + 内嵌静态 WebUI 单文件分发，支持 `edge` / `origin` / `origin --with-panel` / `panel` 四种启动方式；
  - 结合外网网卡 `/proc/net/dev` 真实账单与回源 Linux `TCP_INFO`（L3 出站估算、纯 ACK、重传段），常态 60s 预聚合 Zstd 上报，Live Inspector 按需拉流不偷吃贵线 OUT 流量。

## 架构速览

```mermaid
flowchart LR
    C1["贵线 AI 客户端"] -->|"HTTPS :443"| EdgeNginx["前置原有 Nginx (TLS / 证书 / 其它站点)"]
    EdgeNginx -->|"AI 路由 (gzip off, proxy_buffering off)"| EdgeVG["VeloGate Edge (127.0.0.1:18080)"]
    EdgeVG -->|"去程压缩流 (省 95%~99%)"| OriginVG["VeloGate Origin (:9443 TLS 或回环)"]
    OriginVG -->|"还原 + 全文 SHA-256 验真"| AiGW["本机业务网关 (New API / One API / 自研)"]
    AiGW -->|"回程流 (单向透传 / 双向预压)"| OriginVG
    OriginVG --> EdgeVG
    EdgeVG --> EdgeNginx
    EdgeVG -.->|"WSS 控制通道 (60s 预聚合 + 按需拉流)"| Panel["VeloGate Panel (SQLite WAL + 内嵌 WebUI)"]
```

## 文档导航

| 文档 | 内容说明 |
|---|---|
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | 系统总体架构、单二进制运行角色、Crate 模块划分与实测最优技术栈 |
| [docs/PROTOCOL.md](docs/PROTOCOL.md) | 去程 L0–L3 流水线、`X-VG-*` 协议头、`409` 自愈、回程单/双向矩阵与 `origin-link` 规范 |
| [docs/DEPLOYMENT.md](docs/DEPLOYMENT.md) | Nginx 黄金配置片段、A/B 热切、`edge.toml`/`origin.toml`、硬件档位与 `systemd` 硬边界 |
| [docs/OBSERVABILITY.md](docs/OBSERVABILITY.md) | 双层真实账单口径（`/proc/net/dev` + `TCP_INFO`）、零偷流控制面、SQLite 模型与 4 页 WebUI |
| [ROADMAP.md](ROADMAP.md) | M1 -> M2 -> M3 分阶段里程碑与验收标准 |
| [SECURITY.md](SECURITY.md) | 安全与稳定性硬边界检查清单及漏洞响应说明 |
| [CHANGELOG.md](CHANGELOG.md) | 版本与方案演进记录 |

## 技术栈概览

- **后端 / 数据面**：Rust (`rustc 1.95+`) · `tokio` · `hyper 1.x` · `rustls` (`aws-lc-rs`) · `zstd`/`zstd-safe` · `flate2` (`zlib-rs`) · `moka` (W-TinyLFU) · `mimalloc` · `axum` · `rusqlite` (bundled WAL) · `rust-embed`
- **前端 / WebUI**：React 19 · TypeScript · Vite 6 · Tailwind CSS v4 · shadcn/ui · ECharts（按需引入，内嵌 `< 500 KB` gzip）

## 开源协议

本项目基于 [Apache License 2.0](LICENSE) 开源。
