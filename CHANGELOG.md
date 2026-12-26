# Changelog

本项目变更记录遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/) 规范。

## [0.2.1] - 2026-12-26

首个公开发布至 GitHub（`June-Ink/velogate`）与 GHCR 的多架构版本，补齐 WebUI 全页面 100% 中英双语本地化并加固 GitHub Release / CodeQL 流水线。

### Added
- **WebUI 全页面 100% 中英双语（`EN` / `中文`）本地化**：补齐 `OverviewPage`（图表标题/图例/系列名/节点榜表头）、`NodesPage`（接入向导/表格与卡片全字段/操作按钮）、`PoliciesPage`（熔断中心/M3 策略/源站池/版本回滚/密码轮换/Toast 提示）、`LiveInspector`（筛选栏/异常表/实时流表/三标签抽屉/QUIC & TCP 连接卡/性能瀑布）与侧边栏无障碍标签的全部英文文案，并在切换语言时同步更新 `<html lang>` 与 `document.title`；新增 Vitest 双语描述单测。

### Fixed
- **GitHub Actions 发布与安全扫描加固**：修复 `.github/workflows/release.yml` 多架构 GHCR Manifest 合并步骤对多行 Tag 输出的数组传递方式，并在 `.github/workflows/codeql.yml` 为 Rust 静态分析显式配置稳定版 Rust 工具链。

## [0.2.0] - 2026-12-26

首个 100% 纯净 Apache-2.0 开源标准里程碑版本（含全量 Git 历史清洗、模块化重构、前后端工程化硬化、供应链安全门禁、模糊/性质测试、Prometheus `/metrics`、TOML JSON Schema 与双架构 GHCR 容器镜像）。

### Added
- **Prometheus `/metrics` 观测端点**：Edge（回环）、Origin（强制 HMAC 鉴权）与 Panel（强制管理员鉴权）原生暴露 OpenMetrics/Prometheus 指标端点，兼容现有 Prometheus + Grafana 监控栈。
- **TOML 配置 JSON Schema 与 `velogate schema` 命令**：通过 `schemars` 自动派生并提交 `schemas/{edge,origin,panel}.schema.json`，在 `deploy/{edge,origin}.example.toml` 标注 `#:schema` 实现编辑器自动补全与静态校验。
- **`proptest` 随机无损性质测试 & `cargo-fuzz` 模糊测试套件**：新增 `crates/vg-codec/tests/proptest_lossless.rs`、`crates/vg-proto/tests/proptest_wire.rs` 与独立 `fuzz/`（4 个 libFuzzer 目标：`blob_scanner`、`cdc_decode`、`header_parse`、`tunnel_frame`），验证随机与畸形输入下 100% 比特无损且永不 panic/OOM。
- **前端工程化升级与中英双语（i18n）**：开启 `web/tsconfig.json` `strict: true` / `noUnusedLocals` / `noUnusedParameters`，接入 **Biome**（`pnpm lint`）与 **Vitest** 核心单测（`pnpm test`），并在内嵌 WebUI 顶栏与登录页新增 `EN / 中文` 实时双语切换。
- **一线安全治理与 AI 协作标准件**：新增 `CLAUDE.md`、`docs/adr/`（4 篇核心架构决策记录）、`.github/CODEOWNERS`、`.github/workflows/codeql.yml`、PR `dependency-review`、`ShellCheck` 脚本门禁与 GitHub Release **SLSA Build Provenance** 产物签名；将 [SECURITY.md](SECURITY.md) 升级为国际标准英文安全策略。

### Changed
- **Rust 工作空间强 Lint 硬化与零生产 `.unwrap()`**：在 `Cargo.toml` 新增完整包元信息与 `[workspace.lints]`（`unsafe_code = "deny"`、`clippy::unwrap_used = "deny"`、`dbg_macro = "deny"`、`todo = "deny"`），清零全部 9 处生产 `.unwrap()`，仅对 3 处 Linux 系统调用加注显式 `#[allow(unsafe_code)]` 与 `// SAFETY:` 证明。
- **纯开源 Apache-2.0 前端组件替换**：移除 `web/src/ui-pro/` 商业组件源码（并彻底从全量 Git 历史清除 0 残留），以基于开源 `@heroui/react` v3 + Tailwind CSS v4 + Recharts 的自研轻量组件 `web/src/components/ui/` 替代，并精简 `web/package.json` 6 个冗余依赖包。
- **一线开源大仓工程标准化**：新增 `AGENTS.md`、`CONTRIBUTING.md`、`CODE_OF_CONDUCT.md`、`rust-toolchain.toml`、`rustfmt.toml`、`clippy.toml`、`.editorconfig`、`justfile`、`.github/ISSUE_TEMPLATE/`、`PULL_REQUEST_TEMPLATE.md`、`dependabot.yml`；提交 `Cargo.lock` 与 `web/pnpm-lock.yaml` 实现 CI 可复现构建（`--frozen-lockfile` / `--locked` + `pnpm typecheck`）。
- **Docker 一键体验与双语门面**：新增多阶段 `Dockerfile`、`docker-compose.yml`（含内置模拟 OpenAI/SSE 网关，30 秒本地起全栈）、英文旗舰 [README.md](README.md) 与中文 [README.zh-CN.md](README.zh-CN.md)（含徽章与脱敏实机面板截图）。
- **模块化重构、供应链安全门禁与 GHCR 双架构镜像发布**：
  - 将 5 个千行单体文件拆分为高内聚子模块：`crates/vg-edge/src/server/{mod,state,pipeline,compress,forward,response}.rs`、`crates/vg-origin/src/server/{mod,handler,decode,return_resp}.rs`、`crates/vg-panel/src/db/{mod,types,nodes,metrics,policies,tests}.rs`、`crates/vg-panel/src/server/{mod,auth,ws,nodes,policies}.rs` 与 `web/src/pages/live-inspector/{types,FilterToolbar,TraceTable,TraceDrawer}.tsx`，并移除 `vg-panel` 冗余依赖 `tower-http`；
  - 新增 `deny.toml` 并接入 `cargo-deny`（协议/依赖源/禁令/漏洞门禁）与 `cargo-audit`（RustSec 漏洞库）至 `.github/workflows/ci.yml`、`.cnb.yml` 与 `justfile`；迁移 TLS PEM 加载至 `rustls-pki-types::pem::PemObject` 移除已归档的 `rustls-pemfile`，关闭 `postcard` 未使用的 `heapless` 默认特性，实现 `cargo deny check` 与 `cargo audit --deny warnings` 零漏洞、零告警全绿；
  - 升级 `.github/workflows/release.yml` 与多架构 `Dockerfile`，在 `v*` 标签发布时原生编译 `linux/amd64` + `linux/arm64` 镜像并推送 OCI 多架构 Manifest（含 SBOM 与 Provenance）至 `ghcr.io`。

## [0.1.7] - 2026-12-26

### Fixed
- **修复 A/B 热切后宿主机重启导致的槽位错配 502 (`deploy/ab-switch.sh`)**：切槽重载 Nginx 后自动同步 `systemctl enable` 新活跃槽并 `systemctl disable` 旧槽位，同时将 upstream 替换正则拓宽为 `(18080|18081)`，杜绝宿主机重启拉起未指向槽位的问题。

### Security
- **开源前敏感信息体检与私密域名脱敏**：清理测试代码与文档中残留的生产面板示例域名为标准占位符 `panel.example.com`，确认全仓库零真实密码/Token/服务器 IP。

### Docs
- **全面对齐仓库规范文档至 `v0.1.7` 实机生产态**：同步更新 `ROADMAP.md`、`docs/OBSERVABILITY.md`、`SECURITY.md`、`docs/DEPLOYMENT.md`、`docs/ARCHITECTURE.md`、`docs/PROTOCOL.md`、`README.md` 与 `CHANGELOG.md`。

## [0.1.6] - 2026-12-25

### Added
- **WebUI CCHP 级可观测与排查体验全面升级**：
  - **顶栏常驻系统健康胶囊 (`App.tsx`)**：跨页实时展示在线节点数、累计省流量、综合/稳态压缩比与 409/重传预警，点击直达实时诊断（复用 React Query 缓存，零额外请求）。
  - **总览页 KPI 微型趋势线 + 省流贡献占比分布条 (`OverviewPage.tsx`)**：4 张核心 KPI 卡片内嵌轻量 SVG Sparkline 曲线，新增按「去程 Delta/FastCDC 省流 / L1 附件抠图省流 / 回程字典压缩省流 / 实际线上传输」拆分的比例分布条。
  - **实时诊断重构为高密度表格 + 快捷筛选胶囊 + 三标签侧滑抽屉 (`LiveInspectorPage.tsx` + Panel/Edge 按需回放)**：
    - 顶部新增 8 个一键快捷筛选胶囊（`非 200 失败`、`409 自愈`、`慢请求 >3s`、`Delta 命中`、`FastCDC`、`抠图命中`、`回程转码`、`有丢包重传`，带实时计数）、多维排序、自定义显示列、全屏视图、一键导出 **CSV / JSON**；
    - Panel `/api/live/ws` 新增 `?backfill=50|200|500|2000` 按需回放参数（`ControlHub` 广播通道扩容至 `4096` 防高回放丢帧，离页自动停推保持零偷流）；
    - 点击任意行展开三标签侧滑抽屉：**「概览与 4 段计费」**（每个元信息字段均带**一键「按此筛选」与「复制」**图标）、**「压缩与传输链」**（L1→L2→L3→回程决策链 + 真实 QUIC `quinn` / `TCP_INFO` 流量卡）、**「性能瀑布」**（统一 6 段色块堆叠时间轴 + 占比拆分）。
  - **节点管理升级 (`NodesPage.tsx`)**：新增集群 5 项顶部汇总条、按节点状态筛选及**卡片 / 高密度表格**视图一键切换。

## [0.1.5] - 2026-12-25

### Security
- **公网 Panel 登录防爆破与安全加固**：`/api/auth/login` 与 `/api/nodes/register` 新增按客户端 IP 滑动窗口防爆破限流（在 Argon2id 校验前拦截，10 分钟内失败 8 次锁定 5 分钟并返回 `429 Too Many Requests` + `Retry-After`，彻底阻断公网 Argon2 CPU DoS），Argon2 校验迁移至阻塞线程池不卡事件循环；HTTPS 场景自动启用 `HttpOnly; Secure; SameSite=Lax` Cookie；移除宽泛的 `CorsLayer::allow_origin(Any)` 收紧为同源策略；新增 `POST /api/auth/change-password` 接口及策略页在线修改管理员密码卡片。
- **QUIC `origin-link` 双向 HMAC 挑战互认（`AuthHelloV2` / `AuthOkV2`）**：Edge 握手时附带 16 字节随机 nonce，Origin 校验客户端后回传基于 `shared_secret` 的常量时间 HMAC-SHA256 服务端签名（`AuthOkV2`），阻断跨国 UDP 中间人伪装 Origin；Origin 同时后向兼容旧版 `AuthHello` 以支持零中断滚动升级。

### Fixed
- **修复 A/B 双槽热切期间旧槽退出误删新槽控制面连接的竞态 Bug**：`ControlHub` 为每条 Edge WSS 连接分配单调递增 `conn_id`，旧槽 15 秒排空退出时仅在 `conn_id` 仍为当前活跃槽位时才移除句柄并标记 `Offline`，确保 A/B 热切后 Live Inspector 按需订阅与秒级热推策略 100% 持续可用。

### Added
- **SQLite WAL 长期运行自动小时归档与过期清理**：Panel 后台每小时自动将超过 7 天的 60s 细粒度 `metric_rollups` 原子聚合成 `3600s` 小时桶（零字节损失），并清理超过 365 天的小时历史、30 天以上的异常事件与 7 天以上过期 Bootstrap Token，同时执行 `PRAGMA optimize` 与被动 WAL checkpoint；Overview 总览页新增「近 30 天」时间范围视图。

## [0.1.4] - 2026-12-25

### Added
- **QUIC `origin-link` 真实传输层采集（`quinn::Connection::stats()`）**：替换 QUIC 链路的占位估算公式，按请求起止真实采集 UDP 出/入站加密净荷、出/入站 UDP 数据报、发送 `STREAM`/`ACK` 帧、`path.lost_packets` 丢包重传（接入 `high_retrans` 异常告警）以及精确 IP+UDP L3 包头开销（IPv4 `28 B` / IPv6 `48 B`）；`TcpConnCard` 新增 `transport: "tcp" | "quic"` 字段，Live Inspector 动态渲染 QUIC / TCP 连接流量卡。
- **4 段双向计费、稳态去程压缩比与多服务宿主机网卡隔离**：
  - `LiveTraceSample` / `MetricRollupPayload` 与 Panel SQLite 新增 `client_out_bytes`（第 4 段 Edge → 客户端回程实际出站）、`steady_raw_up_bytes` / `steady_wire_up_bytes`（命中 Delta / FastCDC / Blob 的稳态压缩比，避免首轮随机大图拉低读数），启动时自动执行幂等 `ALTER TABLE` 零停机列迁移；
  - Overview 总览页显式拆分 **VeloGate 出站（回源 L3 + 客端 OUT）** 与 **整机网卡 TX（及 VeloGate 占比%）**，主趋势图默认屏蔽同机其它服务噪声并提供一键「叠加整机 TX」按钮；Live Inspector 抽屉新增 4 段双向计费拆解卡。
- **同步更新技术规范文档**：更新 `docs/PROTOCOL.md`、`docs/OBSERVABILITY.md` 与 `ROADMAP.md`（新增 M3.5 生产打磨记录）。

### Fixed
- **消除 Origin 重启升级期间 QUIC 隧道首包 `502 Bad Gateway`**：Origin 在收到 `SIGTERM`/`SIGINT` 时优雅调用 `endpoint.close(0, b"origin-restart")` 发出 QUIC `CONNECTION_CLOSE` 并快速退出（`vg-cli` 嵌入式 Panel 同步优雅收尾）；Edge 收紧 QUIC keepalive（`5 s`）与 idle timeout（`15 s`），在 Stream 0 关闭时立刻剔除失效会话，并在发送请求前遭遇旧连接失效时自动重连并静默重试 1 次（新增 `e2e_m3_quic_origin_restart_zero_502_auto_reconnect` 回归验证）。

## [0.1.3] - 2026-12-25

### Added
- **双向计费 `zstd(sse-v1) → gzip` 实时流式转码**：在 `billing_mode = "bidirectional"` 且源站支持 `sse-v1` 静态字典时，对仅支持 `gzip` 的白名单客户端（如 `codex` / `claude` / `curl` / `python-httpx`）自动改为 `Origin --(15ms SSE 微批 + zstd(sse-v1), ~6× 省 IN)--> Edge --(实时解压并转流式 gzip Z_SYNC_FLUSH 省 OUT)--> 客户端`，显著压低双计费节点回程 IN 流量。
- **全模式回程压缩前原始明文字节精准记账**：Origin 压缩回程时通过 `X-VG-Raw-Down-Bytes` 响应头（已知 `Content-Length`）、HTTP Trailer（HTTP/1.1 & H2 流式，Edge 拦截剥离不透传客户端）与 QUIC Stream 0 `ControlFrame::RespStats` 精确上报压缩前字节数，彻底消除 `Passthrough` 模式下 Panel 回程省流比虚报 `1.00x` 的问题。
- **完成 [ROADMAP.md](ROADMAP.md) 真机双 VPS 全链路验收**：记录 `DMIT ↔ OVH` 实机多轮源码 Delta、512 KiB 高熵截图 L1 抠图、冷启动 FastCDC 与真实 `gpt-6.2-sol` 4 轮 SSE 双向回程压测结果。

## [0.1.2] - 2026-12-25

### Fixed
- **修复公网 `wss://` 控制面连接时 Rustls CryptoProvider panic**：在 `vg-cli` 入口与 `vg-edge::control_client` 显式调用 `aws_lc_rs::default_provider().install_default()`，解决依赖树同时启用 `aws-lc-rs` 与 `ring` 时 `tokio-tungstenite` 拨号 `wss://` 触发 panic 的问题，并补充回归单测。

## [0.1.1] - 2026-12-25

### Added
- **私有仓库 Token 下载支持与双架构 `musl` 全静态发布/检查**：
  - `deploy/install.sh`：新增 `--token`（以及 `CNB_TOKEN` / `GITHUB_TOKEN` / `GH_TOKEN` / `VELOGATE_TOKEN` 环境变量，通过 `chmod 600` 临时 `curl -K` 传递不泄露到 `ps`）、CNB `--version latest` 自动解析、免 root 宿主机体检 `--check-compat`、`--libc <auto|gnu|musl>` 自动选包（CNB Debian 13 `glibc < 2.38` 或 Alpine 自动切 `musl`），以及覆盖 `/usr/local/bin/velogate` 前的静态/动态链接与 `--version` 运行预检
  - `scripts/package-release.sh`：支持 `amd64-musl` / `arm64-musl` 打包；新增 `readelf`/`ldd` 强门禁确保 `-musl` 产物零 `PT_INTERP`/零 `DT_NEEDED` 100% 静态链接，并为 `gnu` 产物自动打印最低 `GLIBC_*` 符号门槛
  - `.ide/Dockerfile`、`.cnb.yml`、`.github/workflows/release.yml`：补齐原生 `x86_64-unknown-linux-musl` 与 `aarch64-unknown-linux-musl` 全静态双架构构建与发布（已在 CNB 实测全静态二进制启动 `origin --with-panel` 通过），并同步更新 `docs/DEPLOYMENT.md`

## [0.1.0] - 2026-12-25

### Added
- 补齐 **生产双 VPS 部署套件与 CNB/GitHub 双平台多架构 Release 流程**：
  - 生产配置模板与自动化脚本：`deploy/origin.example.toml`、`deploy/edge.example.toml`、`deploy/nginx-origin-panel.conf`、`deploy/nginx-edge-ai.conf`、`deploy/99-velogate.conf`、`deploy/velogate-panel.service`、`deploy/install.sh` 及非 root 加固后的 `systemd` 单元
  - 双平台多架构发布流水线：新增统一打包脚本 `scripts/package-release.sh`、`.cnb.yml` `tag_push`（原生 `amd64` + `arm64:v8` 构建 + `git:release` + `cnbcool/attachments`）以及 `.github/workflows/{ci,release}.yml`（原生 `ubuntu-22.04` + `ubuntu-22.04-arm` 构建 + `SHA256SUMS.txt` + GitHub Release），并更新 `docs/DEPLOYMENT.md` 完整上线手册
- 完成 **M3 极致省流、复用长隧道与多源站高可用** 全量实现并在 CNB 16 核环境与真实浏览器验证通过（工作空间 **42/42** 全绿，单二进制 `21 MiB`，HeroUI v3 Pro WebUI `489 KB` gzip）：
  - **FastCDC 混合分块引擎 (`vg-codec/src/cdc.rs`, `vg-cache/src/edge_chunk.rs`)**：新增 Fail-Closed `x-vg-cdc+zstd` / `x-vg-skel+cdc+zstd` 编码、`EdgeChunkIndex` 零原文块哈希索引、`OriginChunkCache` 及 `409 missing-chunk` 精准自愈；当冷启动新会话、超 4 MiB 滑动窗口或中间编辑裁剪触发时自动切换 FastCDC 混合模式，CNB 实测 9 组全新会话首轮 180 KiB 公共提示词达 **`106.0×`（省流 `99.06%`）**
  - **SSE 微批合包、心跳降频、流式 Brotli 与静态 Zstd 字典 (`vg-sse`)**：实现 `SseCoalescerBody`（首块 0ms 直吐、可配延迟/字节窗、关键事件硬 flush、`: keep-alive` 降频）、`StreamingBrotliEncoder`（独立实测 UA 白名单）与内置只读静态字典 `sse-v1`（`X-VG-Resp-Dict`）；实测 80-token 高频 SSE 爆发帧数从 `90 -> 17`（降 `5.3×`），净荷再降 `46.3%`
  - **`origin-link` 复用长隧道与多源站高可用 (`vg-proto/src/tunnel.rs`, `vg-origin/src/quic_link.rs`, `vg-edge/src/{quic_client,origin_pool}.rs`)**：支持 HTTP/2（`origin_link_h2`）与 QUIC（`quinn` `origin_link_quic`，含动态 Header 字典、单次握手鉴权、异步 `AckBlobs` 推送与 `HasBlobs` 大附件预探）；新增基于 HRW 一致性哈希的多源站池与故障自动摘除/零报错切换
  - **宿主机体检命令与 WebUI M3 升级 (`vg-cli/src/doctor.rs`, `web/`)**：新增 `velogate doctor`（支持 `--json` 与 `/etc/sysctl.d/99-velogate.conf` 调优建议）；WebUI 策略页新增 FastCDC、SSE 微批、静态字典 `sse-v1`、独立 `br`/`zstd` 白名单及多源站池热编辑，Live Inspector 高亮 `x-vg-cdc+zstd`、`origin-link` 与 `conn_shared`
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
