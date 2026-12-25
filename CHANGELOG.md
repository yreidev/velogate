# Changelog

本项目变更记录遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/) 规范。

## [Unreleased]

### Added
- 完成 **M2 零偷流控制面 + 账单级观测 + HeroUI v3 Pro 4 页 WebUI** 实现并在 CNB 16 核容器与真实浏览器验证通过：
  - **解耦控制面 (`crates/vg-panel`)**：支持 `velogate origin --with-panel` 内嵌与 `velogate panel` 独立运行；SQLite WAL 持久化（`admin_users` Argon2id、`bootstrap_tokens`、`nodes`、`config_versions`、`key_overrides`、`metric_rollups`、`anomaly_events`）、Bootstrap Token 注册换发持久节点凭据、版本化热策略推送与一键回滚、WSS 按需订阅代理（`LiveViewerGuard` RAII 自动开/停推）、`rust-embed` 内嵌静态前端
  - **Edge 控制代理与账单观测 (`crates/vg-edge`)**：Linux `/proc/net/dev` 外网网卡增量采集 + `/proc/self/statm` RSS + 回源 Socket `getsockopt(IPPROTO_TCP, TCP_INFO)` 精确单请求/共享连接流量卡（含精确 `socket_id` 复连接追踪与 HTTP/1.1 Keep-Alive 协议规范化）、5,000 条本地脱敏环形诊断缓冲 + 60s Zstd 预聚合上报、`ArcSwap<ActivePolicy>` 无锁秒级 API Key 熔断与离线策略持久化、以及 `409 missing-blob` 按缺失下标精准增量补传
  - **HeroUI v3 Pro 4 页 WebUI (`web/`)**：内联裁剪 15 个 HeroUI v3 Pro 核心组件（`AppLayout`/`Sidebar`/`Navbar`/`Kpi`/`TrendChip`/`AreaChart`/`BarChart`/`Timeline`/`Segment` 等，构建总 gzip 体积 `487 KB`），实现「省流账单总览」「节点管理与一键接入向导」「按需拉流实时诊断（TCP_INFO + 6 段耗时瀑布）」「策略与 API Key 秒级熔断中心」及暗/亮双主题切换
  - **CI & 端到端测试**：更新 `.cnb.yml` 先编译 `web/` 再全量校验 Rust；新增 Linux `TCP_INFO`/`/proc/net/dev` 单测与 `crates/vg-panel/tests/e2e_m2.rs`（覆盖 Bootstrap 注册、WSS 按需拉流、热推 Key 熔断、60s Rollup 入库，工作空间 30/30 全绿）
- 完成 **M1 核心双端省流引擎** Rust Workspace 实现并在 CNB 16 核容器验证通过：
  - 8 个高内聚 Crate：`vg-proto`、`vg-codec`、`vg-cache`、`vg-sse`、`vg-origin`、`vg-edge`、`vg-panel`（M2 占位）、`vg-cli`（单二进制 `velogate`，`mimalloc` + `zstd-safe with-rust-allocator`）
  - 运维产物：`deploy/velogate-edge@.service`、`deploy/velogate-origin.service`、`deploy/ab-switch.sh` 及 `velogate nginx-snippet`
  - 27 项单元与端到端集成测试（`crates/vg-edge/tests/e2e_m1.rs`）及 3 组可复现基准压测（`crates/vg-edge/examples/m1_bench.rs`）
- 完成 **VeloGate 技术方案 v3（务实专注省流版）** 定稿并初始化仓库规范文档体系：
  - `README.md`、`ROADMAP.md`、`SECURITY.md`、`CHANGELOG.md`
  - `docs/ARCHITECTURE.md`：单二进制解耦架构、8 个高内聚 Crate 布局与经 `crates.io` 实时校验的 Rust/WebUI 最优依赖栈
  - `docs/PROTOCOL.md`：去程 L0–L3 无损瘦身协议（含 `\/` Base64 转义、`CCtx/DCtx` 池化、chunked 阈值探测、`409` 自愈）、回程单/双向统一矩阵与 M3 `origin-link` 规范
  - `docs/DEPLOYMENT.md`：Nginx 黄金配置片段（防缓存/防 POST 重试/A/B 热切）、Edge 硬件档位预设、`systemd` 硬边界与 Origin 多 Host 路由重写
  - `docs/OBSERVABILITY.md`：双层真实账单口径（`/proc/net/dev` + 回源 `TCP_INFO`）、零偷流按需拉流架构、SQLite WAL 模型与 4 页 WebUI 规划

### Changed
- 完善 `docs/PROTOCOL.md`（并同步 `docs/ARCHITECTURE.md`、`ROADMAP.md`）补充以下协议与性能边界优化：
  - **M1**：明确客户端自带 `Content-Encoding` 默认安全直通规则；新增 `X-VG-New-Blobs` 实现首轮含新附件时双端去图骨架对齐；新增 `X-VG-Ack-Base` 显式基准入库确认、`GET /__vg/capabilities` 能力探活与不兼容平滑降级透传、最长公共前缀快速选基及可选本地发包模式（`local_agent`）；Edge `BaseCache` 改用 `lz4_flex` 压缩态存储以扩容低配内存活跃会话数 4×~6×；补齐 M1 5 组可复现基准与混沌压测验收标准
  - **M2**：新增直连 `103 Early Hints` 提前回传 `X-VG-Ack-Blobs` 与 `409 missing-blob` 按缺失下标精准增量补传
  - **M3**：将 `fastcdc` 升级为超长上下文/冷启动通用分块 + 尾部 Delta 混合引擎，新增内部双向回程预训练静态 Zstd 字典（`X-VG-Resp-Dict`）与 `origin-link` 异步 `AckBlobs`/`HasBlobs` 控制帧
