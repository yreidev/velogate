<div align="center">

# VeloGate

**面向 AI API 网关的比特级无损双端省流与传输加速引擎**

[![CI](https://github.com/yreidev/velogate/actions/workflows/ci.yml/badge.svg)](https://github.com/yreidev/velogate/actions/workflows/ci.yml)
[![CodeQL](https://github.com/yreidev/velogate/actions/workflows/codeql.yml/badge.svg)](https://github.com/yreidev/velogate/actions/workflows/codeql.yml)
[![License](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-1.95%2B%20(Edition%202024)-orange.svg)](Cargo.toml)
[![Release](https://img.shields.io/badge/Release-v0.2.3-brightgreen.svg)](https://github.com/yreidev/velogate/releases)
[![Platforms](https://img.shields.io/badge/Linux-amd64%20%7C%20arm64%20(gnu%20%2B%20musl)-informational.svg)](docs/DEPLOYMENT.md)
[![Supply Chain](https://img.shields.io/badge/cargo--deny%20%2B%20audit-0%20warnings-brightgreen.svg)](deny.toml)

[English](README.md) | **简体中文**

</div>

---

**VeloGate** 透明挂载在现网前置 Nginx 与源站 AI 网关（OpenAI / Anthropic / Gemini / New API / One API / LiteLLM / CCHP）之间，通过单二进制双端专精引擎 + 内嵌 WebUI，针对 AI 多轮对话与多模态请求实现 **内容寻址图片抠图去重 + 多基准 Zstd Prefix Delta + FastCDC 混合分块 + `sse-v1` 字典微批合包 + QUIC `origin-link` 复用长隧道**，跨机回源流量直降 **95%+**，同时以 **整包原文 SHA-256 逐字节验真** 保证 100% 比特级无损（零改图、零改 Prompt、不破坏 Prompt Cache）。

## 真实生产实测表现

实测于真实双 VPS 生产链路（**1 vCPU / 2 GiB 双向计费前置 ↔ 8 vCPU / 32 GiB 源站**，`62 ms` RTT，QUIC `origin-link`）：

| 场景 | 真机实测结果 | 说明 |
|---|---|---|
| **24 小时真实混合业务（7,539 请求）** | **`8.38 GiB → 399 MiB`**（**直降 `95.4%`**） | 去程综合 **`23.4×`**（稳态 **`25.3×`**），L1 抠图省 **`3.55 GiB`** |
| **多模态 Agent 对话（Delta + L1 抠图）** | **`13.1 MiB → 5.32 KiB`**（**`2,528×`**） | 单轮实测最高 **`14,655×`**（`11.4 MiB → 819 B`），Edge 零原图常驻 |
| **冷启动全新会话（FastCDC 混合分块）** | **`22.2× ~ 106.0×`** | 跨新会话首轮共享 `system` / MCP `tools` 即命中去重 |
| **双向 SSE 回程（`zstd(sse-v1) → gzip`）** | 回源 IN **`6.1× ~ 12.3×`** / 客端 OUT **`5.7× ~ 6.9×`** | 首字 `0 ms` 透传 + `15 ms` 微批合包（帧数降 `4.2×~5.3×`） |
| **源站平滑重启韧性** | **`~233–400 ms`** 重启、**`0` 个 502** | QUIC `CONNECTION_CLOSE` + Edge 自动重连并静默重试 1 次 |

## 内嵌可观测性 WebUI

采用 **React 19 + Tailwind CSS v4 + 开源版 HeroUI v3 + Recharts** 内嵌至单二进制（零空转监控偷流——Live Inspector 仅打开页面时按需拉流，关页即停）：

![VeloGate 省流账单总览](docs/assets/webui-overview.jpg)

![VeloGate 实时诊断与三标签详情抽屉](docs/assets/webui-live-inspector.jpg)

## 30 秒本地极速体验（Docker Compose）

一条命令在本地拉起完整演示链路（**模拟 OpenAI/SSE 网关 + VeloGate Origin/Panel + VeloGate Edge QUIC 隧道**）：

```bash
docker compose up --build -d
```

- **控制台 WebUI**：浏览器打开 `http://localhost:9090`（演示账号：`admin` / `velogate-demo-pass`）
- **Edge AI 入口**：向 `http://localhost:18080/v1/chat/completions` 发送请求即可体验

```bash
# 通过 Edge -> QUIC origin-link -> Origin -> Mock AI 网关实测流式 SSE
curl -N http://localhost:18080/v1/chat/completions \
  -H "Authorization: Bearer sk-demo-key" \
  -H "Content-Type: application/json" \
  -d '{"model":"velogate-demo-model","stream":true,"messages":[{"role":"user","content":"Hello VeloGate!"}]}'
```

体验完毕执行 `docker compose down -v` 一键清理。

每次发布版本标签时，GitHub Actions 也会自动构建并推送原生双架构（`linux/amd64` + `linux/arm64`）容器镜像至 GHCR：

```bash
docker pull ghcr.io/yreidev/velogate:latest
```

## 架构速览

```mermaid
flowchart LR
    C1["AI 客户端\n(Claude Code / Codex / OpenAI SDK)"] -->|"HTTPS :443"| EdgeNginx["前置原有 Nginx\n(TLS / 证书 / WAF / 控制台)"]
    EdgeNginx -->|"AI 路由 (/v1, /v1beta)\ngzip off, buffering off"| EdgeVG["VeloGate Edge\n(127.0.0.1:18080 / 18081 A/B)"]
    EdgeVG -->|"QUIC :9444 / H2 :9443 origin-link\n(省 95%+，双向 HMAC 互认)"| OriginVG["VeloGate Origin\n(还原 + 全文 SHA-256 验真)"]
    OriginVG -->|"逐字节还原原文\n(剥离 X-VG-*)"| AiGW["本机 AI 业务网关\n(New API / One API / LiteLLM / CCHP)"]
    AiGW -->|"SSE / JSON"| OriginVG
    OriginVG -->|"单向透传 / 双向 zstd(sse-v1)"| EdgeVG
    EdgeVG -->|"按客户端能力转码 gzip/br/raw"| EdgeNginx
    EdgeVG -.->|"WSS 控制通道\n(60s Zstd 预聚合 + 按需拉流)"| Panel["VeloGate Panel\n(SQLite WAL + 内嵌 WebUI)"]
```

## 核心特性

- **保留现网 Nginx，零风险接入**：Nginx 继续管 `:80/:443`、TLS 证书、WAF 与非 AI 站点；VeloGate Edge 在本机回环接管 AI 路由，支持 A/B 双槽（`18080 ↔ 18081`）零中断热切换并自动同步 `systemd enable/disable` 防重启错槽。
- **去程四级无损瘦身（L0–L3）**：
  - **L1 内容寻址附件抠图**：协议无关提取 `>= 32 KiB` Base64（兼容 `data:...;base64,` 与 `\/` 转义）及 `multipart/form-data`，结合香农熵防误抠；Edge 仅存 64 B 摘要索引，零原图常驻内存。
  - **L2 多基准 Zstd Prefix Delta + FastCDC**：按租户隔离的 LZ4 压缩态 `BaseCache`（同等内存扩容 `3×~5×` 会话）、无会话头 `xxh3` 前缀聚类、4 基准候选池抗并行子 Agent 覆写，叠加 FastCDC 混合分块解决冷启动与超 `4 MiB` 窗口断崖。
  - **L3 Fail-Closed 与无感自愈**：专属 `Content-Encoding: x-vg-*`（不兼容源站必返 `415`）、全文 `SHA-256` 强制验真、以及 `409` 透明自动补发（支持 `missing-blob` / `missing-chunk` 精准补传）。
- **单向 / 双向计费原生通吃**：
  - 单一 `billing_mode`（`out_only` / `bidirectional`）适配混合计费集群；
  - 双向回程支持 `Origin zstd(sse-v1) → Edge 实时流式转码 gzip (Z_SYNC_FLUSH)`、首块 `0 ms` SSE 微批合包、心跳节流与按 API Key 秒级熔断。
- **QUIC `origin-link` 复用长隧道与多源站高可用**：
  - 常驻 `quinn` QUIC 隧道（`AuthHelloV2`/`AuthOkV2` 双向挑战互认、动态头字典、Stream 0 异步 `AckBlobs` / `HasBlobs`、`SIGTERM` 优雅 `CONNECTION_CLOSE` 零 502 重启），支持 H2 自动降级与多源站 HRW 一致性哈希故障摘除。
- **账单级观测与生产安全加固**：
  - 实采 `quinn::Connection::stats()`、Linux `TCP_INFO` 与外网网卡 `/proc/net/dev`（4 段双向计费 + 多服务整机网卡 TX 隔离）、中英双语（`EN` / `中文`）内嵌 WebUI、标准 Prometheus `/metrics` 指标端点（Edge 回环 / Origin HMAC 鉴权 / Panel 管理员鉴权）、SQLite WAL 小时级自动降采样、Panel 登录防爆破限流 + HTTPS `Secure` Cookie、TOML JSON Schema 自动校验（`velogate schema`）以及 `velogate doctor` 内核体检。

## 生产双 VPS 上线指南

完整双 VPS 生产部署（含 `deploy/install.sh` 自动选择 `amd64`/`arm64` 的 `gnu` 或 100% 静态 `musl` 包、Nginx 黄金片段、A/B 零中断热切与防火墙配置）请见 **[docs/DEPLOYMENT.md](docs/DEPLOYMENT.md)**。

## 文档导航

| 文档 | 内容说明 |
|---|---|
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | 单二进制运行角色、8 个 Rust Crate 模块划分与技术选型 |
| [docs/PROTOCOL.md](docs/PROTOCOL.md) | 去程 L0–L3 流水线、`X-VG-*` 协议头、`409` 自愈、回程矩阵与 `origin-link` 规范 |
| [docs/DEPLOYMENT.md](docs/DEPLOYMENT.md) | 双 VPS 部署手册、Nginx 黄金片段、A/B 热切、硬件档位与 Release 流程 |
| [docs/OBSERVABILITY.md](docs/OBSERVABILITY.md) | 4 段双向计费、`/proc/net/dev` + `TCP_INFO`/`quinn` 流量卡、零偷流控制面与 WebUI |
| [docs/adr/README.md](docs/adr/README.md) | 架构决策记录（ADR），沉淀协议、缓存与隧道核心取舍依据 |
| [fuzz/README.md](fuzz/README.md) | `cargo-fuzz` 模糊测试套件，覆盖高风险编解码与二进制帧解析器 |
| [schemas/](schemas/) | `edge.toml` / `origin.toml` / `panel.toml` 自动生成的 JSON Schema |
| [ROADMAP.md](ROADMAP.md) | M1 → M2 → M3 → M3.5 里程碑与真机验收记录 |
| [SECURITY.md](SECURITY.md) | 安全与稳定性硬边界检查清单及漏洞响应说明 |
| [AGENTS.md](AGENTS.md) | 面向贡献者与 AI Agent 的仓库架构图、安全不变式与校验命令 |
| [CONTRIBUTING.md](CONTRIBUTING.md) | 开发协作流程、PR 自检清单与提交规范 |
| [CHANGELOG.md](CHANGELOG.md) | 各版本变更记录 |

## 技术栈概览

- **数据面与控制面**：Rust (`1.95+`, Edition 2024) · `tokio` · `hyper 1.x` · `quinn` (QUIC) · `rustls` (`aws-lc-rs`) · `zstd`/`zstd-safe` · `fastcdc` · `lz4_flex` · `flate2` (`zlib-rs`) · `brotli` · `moka` (W-TinyLFU) · `mimalloc` · `axum` · `rusqlite` (bundled WAL) · `rust-embed`
- **内嵌 WebUI**：React 19 · TypeScript · Vite 6 · Tailwind CSS v4 · `@heroui/react` v3（纯开源版）· Recharts

## 开源协议

本项目基于 [Apache License 2.0](LICENSE) 开源。
