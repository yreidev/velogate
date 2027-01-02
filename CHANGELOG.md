# Changelog

本项目变更记录遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/) 规范。

## [0.3.4] - 2027-01-02

QUIC UDP 异常自动降级 TCP HTTP/2 与后台无感恢复版本，彻底消除跨境 UDP 限速/丢包导致的人工绕过运维负担。

### Added
- **QUIC (`:9444`) → TCP HTTP/2 (`:9443`) 自动秒级降级与后台自愈恢复 (`vg-edge`)**：
  - `OriginTarget` 在 `origin_link_quic` 模式下同步初始化多路复用 TCP TLS HTTP/2 客户端（`build_h2_origin_client`）与独立的 QUIC 降级熔断状态（指数退避冷却 `30s → 60s → 120s → 240s → 300s`），不再因为单边 UDP 丢包误将健康源站摘除出池；
  - 当 QUIC 握手或链路发生连接/传输失败（`StaleConnection` / `Transport`）时，**当次请求透明切换至同源站 TCP HTTP/2 (`:9443`) 完成压缩转发**（保持完整 L0–L3 Zstd Delta / Blob / FastCDC 压缩与零 502，且对 `Timeout` 严格不重放 POST 防止重复计费）；
  - 降级期间 `HasBlobs` 预探、能力探测与数据请求均零延迟直走 TCP HTTP/2，实时请求日志如实标注 `TCP` 传输；后台每 `<= 15s` 巡检到期节点，一旦 UDP `:9444` 双向鉴权恢复即自动切回 QUIC；
  - 新增 Prometheus 指标 `velogate_edge_quic_fallback_total`，并新增 `e2e_quic_udp_outage_falls_back_transparently_to_tcp_h2` 端到端 UDP 黑洞故障演练测试。

## [0.3.3] - 2027-01-01

单用户纯密码登录、服务端上传处理自定义头像、左下角个人资料卡片与跟随浏览器带记忆主题升级版本。

### Added
- **单用户纯密码登录 (`vg-panel`, `web`)**：
  - `POST /api/auth/login` 支持免用户名仅传密码登录（100% 向后兼容旧版带 `username` 请求）；
  - 登录页精简为「输入密码解锁」卡片，自动聚焦密码输入框并支持显示/隐藏密码切换。
- **服务端上传处理自定义头像与个人资料卡片 (`vg-panel`, `web`)**：
  - SQLite `admin_users` 零停机幂等迁移新增 `display_name`、`avatar_url` 字段；新增 `PATCH /api/auth/profile`、`POST/GET/DELETE /api/auth/avatar`；
  - 后端引入纯 Rust `image`（零 C 依赖，兼容 `gnu`/`musl`），对上传图片（PNG/JPEG/WebP/GIF，≤ 5 MiB）执行魔数校验、防解压炸弹像素/内存上限保护、1:1 居中裁切 + Lanczos3 缩放为 `256×256` PNG 并自动清除全部 EXIF/GPS 元数据，原子落盘后经鉴权接口返回（附 `nosniff` 与长效缓存）；
  - 侧边栏左下角重构为带圆角头像、显示昵称、版本信息与独立退出按钮的个人卡片，点击可打开「个人资料与安全」原生 `<dialog>` 弹窗，支持拖拽/点击上传头像、移除头像、6 套内置渐变字母底色、修改昵称及快捷修改登录密码。
- **默认跟随浏览器并带记忆的三态主题 (`web`)**：
  - 移除硬编码默认暗色，首屏内联预同步脚本在首次绘制前读取 `localStorage`（`vg_theme`）或回退系统 `prefers-color-scheme`，彻底消除首屏主题闪烁并同步原生 `color-scheme`；
  - 实时监听系统明暗切换与多标签同步，登录页、顶栏与个人设置弹窗均支持「跟随浏览器 / 亮色 / 暗色」三态切换与本地记忆。

## [0.3.2] - 2027-01-01

控制台全页面 UI 精修、图表可读性、亮色对比度与移动端体验打磨版本。

### Changed
- **控制台界面层级与信息密度精修 (`web`)**：
  - 总览页将 4 张 KPI 卡片合并为统一 4 列指标带，仅突出核心「上行压缩比」字重与绿色焦点；移除重复页内副标题并收紧图表区高度，使 X 轴时间刻度与「各节点压缩效率排行」首行完整落在 `1440×900` 首屏内；
  - 节点页收束 5 格汇总卡片为单行指标条，去除套娃边框，精简常规状态彩色胶囊（保留高饱和胶囊专用于「离线 / 严重告警 / 预警」等异常信号），移动端首屏可直接呈现首张节点卡片；
  - 策略页与告警页改用分割线分层替代多层嵌套边框；告警页所有开关与提交按钮统一迁移至 HeroUI v3 `Switch` / `Button`，全局统一按钮圆角（`rounded-xl`），进度条轨道收细至 `4px`。

### Fixed
- **修复总览图表 Y 轴左侧数字截断与中间柱状标签缺失 (`web`)**：为面积图与柱状图 Y 轴增加紧凑数值格式化（`120k` / `14k`）与固定 `width={48}`，柱状图 X 轴补齐 `interval={0}` 与截断格式化，彻底消除大数值截断与柱子漏标。
- **修复亮色主题语义色与按钮对比度不达标 (`web`)**：调优亮色画布与 `--success` / `--warning` / `--danger` / `--muted` / `--accent` 变量，全部文字与按钮对比度达到 WCAG AA 标准（`contrastLow` 归零）。
- **修复移动端输入框自动缩放、孤字换行、离线状态误报与首屏跳动 (`web`)**：
  - 移动端（`< 640px`）表单输入与下拉选择框字号下限提升至 `16px`，消除 iOS 自动放大；
  - 节点卡片右侧「源站延迟」加 `shrink-0 whitespace-nowrap` 消除中文孤字换行；
  - 实时请求日志选中离线节点时准确展示「节点已离线 · 暂停推流」及离线空态说明，不再误报绿色「实时接收中」；
  - 为顶栏健康条、总览图表与实时日志表预留稳定占位高度并补齐多行说明行高，将页面布局偏移（CLS）从 `0.35+` 降至 `~0.00`。

## [0.3.1] - 2027-01-01

多渠道实时告警通知、节点分组与标签管理，以及多维可观测与账单分析升级版本。

### Added
- **多渠道实时告警通知中心 (`vg-panel`, `web`)**：
  - 新增 `AlertEngine` 与 SQLite `alert_channels` / `alert_rules` / `alert_events` 表（30 天自动留存清理），零新增外部 Rust 依赖，原生支持 **Telegram、飞书/Lark（含 HMAC 加签）、钉钉（含 HMAC 加签）、企业微信、Bark 与通用 JSON Webhook**；
  - 内置 5 类运维规则与按 `(rule, node)` 冷却去重：节点离线（默认 30 秒宽限期防 A/B 切换误报 + 恢复上线自动通知）、缓存补传激增、回源丢包重传偏高、节点内存 RSS 预警、远程 OTA 升级失败/回滚/成功通知；
  - 内置 DNS 解析级 SSRF 防护（拦截回环与云元数据 IP）、API 响应自动脱敏隐藏 Webhook 密钥/Token、一键「测试推送」与新增「告警与通知」页面（侧边栏 + 顶栏 24h 告警角标）。
- **节点分组、别名、标签、单价与离线清理 (`vg-panel`, `web`)**：
  - 零停机幂等迁移 `nodes` 表新增 `display_name`、`group_name`、`tags_json`、`note`、`unit_price_per_gib`（心跳上报不覆盖面板托管元数据）；
  - 新增 `PATCH /api/nodes/{id}` 与 `DELETE /api/nodes/{id}`（在线节点返回 `409` 防误删）；节点页支持分组胶囊筛选、同组批量直通/恢复/升级，以及原生 `<dialog>` 节点元数据编辑弹窗（分组自动联想补全）。
- **更强的总览观测与账单导出 (`vg-panel`, `web`)**：
  - `GET /api/overview` 支持 `?group=` / `?node_id=` 下钻筛选，同步返回上一等长周期 `prev_totals` 用于 KPI 卡片环比对比；
  - 总览主图新增「上行对比 / 下行响应 / 补传与重传」三视图切换，费用估算器支持按各节点独立单价混合核算，并新增一键导出防 CSV 公式注入的周期流量账单报表；
  - Prometheus `GET /metrics` 同步暴露 `velogate_panel_alerts_24h` 及带 `group` 标签的 `velogate_node_online` / `velogate_node_saved_bytes_24h`。

## [0.3.0] - 2027-01-01

零 SSH 全网远程升级（OTA）与控制台术语通俗化重构里程碑版本。

### Added
- **零 SSH 远程一键升级与回滚闭环 (`vg-proto`, `vg-edge`, `vg-panel`, `deploy`, `web`)**：
  - **节点运行态版本遥测**：`RuntimeNodeStats` 新增 `version`、`arch`、`libc`、`listen_port`、`uptime_secs`、`updater_ready` 字段（向后兼容旧节点心跳），面板实时呈现全网节点版本、架构、活跃槽位与运行时长；
  - **最小权限宿主机升级器 (`deploy/velogate-updater.{sh,service,path}`)**：保持 `velogate` 主进程非特权沙箱（`User=velogate` + `ProtectSystem=strict`），仅由 `systemd.path` 唤醒只读本地 `/etc/velogate/updater.conf` 的受限升级器；严禁外部下发 URL，双端独立校验 `.sha256`、`--version` 预检、自动备份 `/usr/local/bin/velogate.prev`，Edge 节点自动走 `velogate-ab-switch` 零中断切槽，健康检查失败自动回滚；`deploy/install.sh` 自动安装并启用 `velogate-updater.path`；
  - **控制面版本检查与编排 API (`vg-panel`)**：新增 `GET /api/releases/latest`（10 分钟缓存 + 强制刷新，支持 GitHub / CNB）、`POST /api/nodes/{id}/upgrade`、`POST /api/nodes/{id}/rollback`、`POST /api/system/upgrade`、`POST /api/system/rollback` 以及 `UpgradeProgress` 实时阶段推送；Edge/Panel 均本地固化 `upgrade.{source,repo,libc}` / `release_{source,repo}`。
- **控制台术语通俗化重构、一键场景预设与费用节省估算 (`web`)**：
  - 全面统一中英文通俗标准术语（如「去程/回程」→「上行/下行」、「抠图」→「附件去重」、「409 自愈」→「缓存补传」、「旁路/排水」→「直通透传/维护停流」），并在导航栏「节点与升级」自动显示新版本徽标；
  - 节点管理页新增 **版本与远程升级中心**（查看源站/控制台版本、一键检查更新、单节点升级/回滚、全网批量升级落后节点、实时阶段进度条与原生 `<dialog>` 安全二次确认弹窗）；
  - 策略页新增 **一键场景预设**（极致省流 / 极速低延迟 / 保守兼容），总览页新增可折叠 **流量费节省估算器**（本地持久化单价）。

## [0.2.4] - 2027-01-01

运维闭环、控制面进阶安全与 WebUI 体验全面收口版本，补齐生产全量审计的最后 6 项遗留优化。

### Added
- **进程内 `SIGTERM`/`SIGINT` 优雅排水 (`vg-edge`, `vg-panel`, `vg-cli`)**：
  - Edge 收到终止信号后立即切入 `Draining`（`/healthz` 返 `503`），停接新连接并等待活跃请求与 SSE 流排空（最长 30 s），退出前通过 WSS 主动补刷最后一份 `MetricRollupPayload` 防账单尾段丢失；
  - Panel 收到终止信号后执行 Axum 优雅排水并对 SQLite 执行 `PRAGMA wal_checkpoint(TRUNCATE)`；`origin --with-panel` 改为共享信号扇出 + `tokio::try_join!` 确保 Origin QUIC `CONNECTION_CLOSE` 与 Panel WAL 落盘双双完成。
- **策略热推实时重建 `ZstdPool` 与清空源站池回退 (`vg-edge`)**：`EdgeState.zstd_pool` 升级为 `ArcSwap<ZstdPool>`，热改 `max_window_log` / `compress_concurrency` / `compress_queue_timeout_ms` 无需重启 Edge 即秒级生效；Panel 清空 `origins` 覆盖时自动回退至本地 `edge.toml` 源站配置。
- **独立只读 Prometheus `metrics_token` 与独立 Panel 部署模板 (`vg-proto`, `vg-panel`, `deploy`)**：新增 `PanelConfig.metrics_token`（常量时间校验，仅授权 `GET /metrics`、绝不授予管理 API 权限）；新增 [panel.example.toml](deploy/panel.example.toml) 并在 `deploy/install.sh --role panel` 自动初始化 `/etc/velogate/panel.toml`。

### Security
- **消除控制面 URL 密钥泄漏与登出即刻吊销单条 Session (`vg-edge`, `vg-panel`, `web`)**：
  - Edge `/control/ws` 握手鉴权迁入 `Authorization: Bearer <node_token>` 请求头（Panel 保持 `?token=` 兼容滚动升级），浏览器 `/api/live/ws` 复用同源 `HttpOnly` `vg_session` Cookie 不再在 URL 附带 `?token=`，彻底杜绝密钥落入 Nginx 访问日志；
  - Panel `POST /api/auth/logout` 立即将当前 Session Token SHA-256 写入吊销表，登出后原 Cookie 立即失效无法重放。
- **Live Inspector CSV 导出防公式注入 (`web`)**：对 `=`, `+`, `-`, `@`, `\t`, `\r` 开头的字符串单元自动前置 `'` 转义，符合 OWASP CSV Injection 防护标准。

### Fixed
- **修复 Panel 7d/30d 降采样整点对齐与趋势图 60× 分界跳变 (`vg-panel`)**：`run_maintenance` 将 `fine_cutoff` / `hourly_cutoff` 严格对齐整点防止拆分半小时桶；`query_overview` 按窗口统一重采样（`1h -> 60s`、`24h -> 300s`、`7d/30d -> 3600s`），彻底消除超 7 天后细粒度与小时桶混拼导致的 60× 断崖跳变与前端上万点卡顿。
- **修复 Live Inspector 前端断线不重连、多节点自动跳节点与 2000 条回放卡顿 (`web`)**：新增指数退避自动重连（1s→8s）、锁定已选节点防 15s 刷新跳转串流，并以 80 ms 批量 `Map` 合帧（`O(N+M)` 按 `ts_ms DESC` 保留最新样本）消除 2000 条回放渲染卡顿与最新样本被挤出问题。
- **修复 `deploy/nginx-origin-panel.conf` 旧版 Nginx 兼容性**：采用通用 `listen 443 ssl http2;` 兼容 Ubuntu 22.04 (Nginx 1.18) / Debian 12 (1.22) / Ubuntu 24.04 (1.24+) 并附 Nginx 1.25.1+ 说明。

## [0.2.3] - 2027-01-01

生产 6.5 天实网日志全量排查后的稳定性、省流倍增与安全深度加固合并版本（整合 `v0.2.2` P0 急救修复与 `v0.2.3` 省流/协议/安全升级）。

### Added
- **去程/回程省流倍增与精细化 409 自愈 (`vg-proto`, `vg-cache`, `vg-sse`, `vg-edge`, `vg-origin`)**：
  - **外科式精细 `409` 自愈**：`missing-base` 命中 `x-vg-skel+delta+zstd` 时降级为 `x-vg-skel+zstd` 保留已命中多 MB 附件；`missing-chunk` 仅淘汰缺失分块下标并重编局部 `x-vg-[skel+]cdc+zstd` 保留其余已命中 FastCDC 块与抠图；所有精细补传均受二次 409 兜底保护，内部 `409` 永不外泄；
  - **3 字节紧凑分块确认 (`compact_chunk_ack`)**：新增 `X-VG-Resp-Pref` `;cack=1` 与 `X-VG-Ack-Chunks: all`，大上下文冷启动 HTTP/2 响应头体量从 16–32 KB 骤降至 3 字节并彻底规避 H2 `SETTINGS_MAX_HEADER_LIST_SIZE` 超限；
  - **默认开启 12 ms SSE 微批合包 + 透传 `;ka=` 心跳节流 + 现代 AI IDE/SDK 白名单扩充**：将 `sse_batch_max_delay_ms` 默认值调整为 `12 ms`（首块仍 0 ms 直吐），透传 `;ka=<secs>` 至 Origin 心跳抑制器，并默认将 Cursor、OpenCode、Cline、Roo、Cherry Studio、Continue、LiteLLM、LangChain、AI SDK、Vercel、aiohttp、Bun、Deno、Electron 及主流浏览器加入 `gzip` 回程白名单；
  - **实装有界客户端预压解压 (`limits.decode_client_encoding = true`)**：支持对单层 `gzip`/`x-gzip`/`zstd`/`br` 请求体执行受 `max_decompressed_bytes` 硬上限保护的有界解压与溢写（超限返 `413`），解锁客户端自压请求跨轮 L1/L2 去重；
  - **深层前缀指纹与按源站独立 Base 确认 (`vg-cache`)**：`PrefixFingerprint` 新增 `512 KiB / 1 MiB / 2 MiB / 4 MiB` 深层采样点消除长上下文分支错选；`EdgeBaseCache` 按 `origin_id` 独立追踪 ACK 状态，多源站故障切主零误选 `409`；
  - **Gemini `?key=` / `?api_key=` 租户隔离与追踪指纹**：在 `tenant_scope_from_request`、`extract_session_key` 与 `key_fingerprint_from_request` 全链路纳入 Gemini URL 查询参数凭据，补齐无 `Authorization` 请求的租户隔离与实时诊断 Key 聚合。

### Security
- **QUIC `origin-link` 升级 RFC 9266 级 TLS 1.3 信道绑定双向鉴权 (`AuthHelloV3`/`AuthOkV3`)**：通过 `quinn::Connection::export_keying_material` 将 32 字节 TLS 1.3 EKM 绑定进双向 HMAC 挑战，彻底防御 UDP 代理中继伪造（Origin 向后兼容 `AuthHelloV2`/`AuthHello` 实现零中断滚动升级）。
- **多行 `Content-Encoding` Fail-Closed、RFC 9110 Hop-by-Hop 清理与 Slowloris / 连接超时加固 (`vg-proto`, `vg-edge`, `vg-origin`)**：
  - Origin 校验全部 `Content-Encoding` 请求头行，拦截拆分/混淆双编码绕过；
  - Edge/Origin 严格解析并剥离 `Connection` 头动态指定的 hop-by-hop 头及 `Trailer`；
  - Edge/Origin HTTP/1.1 服务端新增 30 s `header_read_timeout`，Origin TLS 握手新增 10 s 超时，上游与回源客户端统一配置 10 s TCP/TLS 建连超时、`TokioTimer` 空闲池回收、严格按模式隔离 ALPN（`http/1.1` vs `h2`）及 256 KiB H2 Header 列表上限。

### Fixed
- **修复 `OriginLinkH2` 多域名路由丢失、Exact 加权 HRW 与 CPU 并发槽解耦 (`vg-edge`, `vg-origin`)**：
  - `origin_link_h2` 新增 `X-VG-Orig-Host` 透传下游原始 `Host`（Origin 匹配 `[[origin.routes]]` 后剥离），修复 H2 隧道下多域名路由退化为默认上游的问题；
  - `Edge` 将 L1 Blob 扫描与 `HasBlobs` 800 ms 网络预探移出 `zstd_pool` 压缩信号量持槽区间，杜绝网络 RTT 饿死全局压缩并发队列；
  - `Origin` 将 `new_blob_hints` SHA-256 校验、骨架剥离与 `>= 64 KiB` `XvgSkel` 解码下沉至 `spawn_blocking` 线程池，防止大请求阻塞 Tokio 事件循环；
  - `OriginPool` 将加权一致性哈希从线性乘法修正为精确 Weighted Rendezvous Hashing `-weight / ln(u)`，并在 `compress.rs` 对 `XvgSkelDeltaZstd`/`XvgSkelCdcZstd` 做精确能力位检查。
- **彻底根治满容缓存 `409 missing-base` 死循环并压低 Origin 内存 6×–10× (`vg-cache`)**：将 `OriginBaseCache` / `OriginBlobCache` / `OriginChunkCache` / `EdgeBaseCache` / `EdgeBlobIndex` / `EdgeChunkIndex` 全部从 `moka` 默认 `W-TinyLFU` 切换为严格最近使用 `EvictionPolicy::lru()`（修复 `moka` 满容后因严格 `candidate.freq > victims.freq` 100% 拒收 `freq == 0` 新哈希的问题）；`OriginBaseCache` 同步升级为 `lz4_flex` 压缩存储；`EdgeBaseCache` 修复 `buckets` `DashMap` 长期内存泄漏，并优先淘汰未 ACK 候选项以保护已确认基准。
- **修复 QUIC 共享连接账单 N× 并发放大与误报重传 (`vg-edge`)**：改为按 QUIC 连接在每次 60s Rollup 时单调采样一次 `(l3_out_bytes, lost_packets)`（并在连接关闭/替换时汇总余数），彻底消除并发 SSE 导致的 `origin_l3_out_est_bytes` 虚高与超物理网卡 TX 失真；对共享连接 `high_retrans` 告警增加 10s 去重，并杜绝跨连接/换 socket 时误将累计生命周期字节归咎于单次请求。
- **QUIC `origin-link` 并发稳定、防 FD 泄漏与 OOM 封堵 (`vg-proto`, `vg-edge`, `vg-origin`)**：
  - `HeaderDictEncoder` 新增 `confirm_ids` 确认机制（未确认前幂等重发 `HeaderDictInsert`，100% 兼容 v0.2.1 协议）且 Origin 在读取请求体之前即刻应用字典更新、`HeaderDictDecoder` 改用 2,048 槽 FIFO 淘汰取代 8,192 清表，根治并发乱序与长连接清表报错；
  - 新增 `invalidate_if_id(conn_id)` 与错误分类：单请求超时返回 `504` 且绝不关闭共享连接或重复提交非幂等 POST，避免并发重连踩踏；
  - 打破 `OriginQuicLink` `Arc` 循环引用并实现 `Drop` 关闭 Endpoint，修复热推策略时 QUIC 连接与 UDP FD 泄漏；新增 IPv6 回退绑定、`BytesMut` 响应切片复用与 QUIC 透传有界读取防 OOM；
  - Origin QUIC 上游中途断流改用 `send.reset(1)` 取代 `send.finish()`，新增 5s Stream 0 鉴权超时防 Slowloris，并将 `RespStats` 发送改为非阻塞 `try_send`。
- **修复 SSE 流式帧顺序、Keepalive 误吞正文、`HEAD` 响应体与微包负压缩 (`vg-sse`, `vg-origin`, `vg-codec`, `vg-edge`)**：
  - `TransformBody` 在转发 HTTP Trailer 前先刷出最终压缩尾帧（gzip CRC32 等）；`SseCoalescerBody` 缓冲非空时不再丢弃 Trailer，且严格校验行首与 `\n\n` 边界防止 TCP 拆包切在 JSON `:` 处被误判为心跳丢弃；流式 `zstd`/`br` 编码器收紧窗口至 `window_log=17` 并为 `StreamingZstdDecoder` 增加 16 MiB 单块解压上限；
  - 修复 `HEAD` 请求被 Origin 压缩输出空帧体破坏 HTTP/1.1 Keep-Alive 的问题；对 `< 256 B` 非 SSE 小响应跳过压缩消除微包膨胀；
  - 修复上游合法业务 `415` 误将整台 Edge 降级透传、409 部分补传二次冲突透传与 `ZstdPool` `CCtx`/`DCtx` 超额回池泄漏、TLS 握手失败 `TrackedFd` 未及时失效，以及 WSS 断连 Rollup 丢失/重连空转与解压无上限问题。
- **Panel 安全加固、Live Inspector 防假死与 `ab-switch.sh` 原子热切 (`vg-panel`, `deploy`)**：
  - 登录/注册限流改用真实 `ConnectInfo<SocketAddr>`（仅对本机回环反代信任 `X-Real-IP` / 最右侧 `X-Forwarded-For`，忽略伪造 `CF-Connecting-IP` 并在 `deploy/nginx-origin-panel.conf` 显式清空），且满 4,096 桶时严禁清零已有封禁；
  - 管理员改密立即轮换 `0600` `.panel-session-key` 秒级吊销全部旧 7 天 Session；修复 `sha256:` 非 ASCII 输入切片 panic；`/control/ws` 增加 4 MiB 解压炸弹上限；
  - Live Inspector 优雅跳过 `RecvError::Lagged` 并双向 `select!` 立即释放 `_viewer_guard`，`ControlHub::subscribe_viewer` 改为先订阅再请求回放并在 0 观看者时回收通道；`/api/overview` 与 `/metrics` 同步按实时 WSS 在线态校准 `online_nodes`；
  - `deploy/ab-switch.sh` 改为从 Nginx 配置反查活跃槽、前置校验备槽配置、临时副本原子替换 + `nginx -t` 失败自动回滚，并轮询 `velogate_edge_active_inflight == 0` 排空后再停旧槽。

## [0.2.1] - 2026-12-26

首个公开发布至 GitHub（`yreidev/velogate`）与 GHCR 的多架构版本，补齐 WebUI 全页面 100% 中英双语本地化并加固 GitHub Release / CodeQL 流水线。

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
