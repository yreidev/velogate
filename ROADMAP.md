# Roadmap

VeloGate 采用务实的 **3 阶段里程碑** 推进，优先以最短路径跑通核心双端省流收益，再补齐控制面与账单级观测，最后打磨极限压缩与低包头传输特性。

---

## M1：核心双端省流引擎（最快回本）

**目标**：接在现网 Nginx 后，端到端跑通去程 30×~50× 瘦身与安全回程压缩，在小内存前置机上长期稳定零事故运行。

**核心交付物**：
- `crates/vg-proto`：协议头（`X-VG-*` 含 `X-VG-Ack-Base`/`X-VG-New-Blobs`）、Fail-Closed 编码枚举（`x-vg-*`）、`/__vg/capabilities` 能力契约、错误码、本地配置 Schema。
- `crates/vg-codec`：Base64（含 `data:...;base64,` 与 `\/` 转义）/ Multipart 线性扫描、`CCtx/DCtx` 固定池化 Zstd Prefix Delta、全文 `SHA-256` 验真、匿名临时文件溢写（`O_TMPFILE`/unlink）。
- `crates/vg-cache`：基于 `moka` 的按字节配额 W-TinyLFU 缓存（Origin `BaseCache`/`BlobCache`、Edge LZ4 压缩态 `BaseCache` + 最长公共前缀快速选基 + 轻量 `EdgeBlobIndex`）。
- `crates/vg-sse`：基于 `flate2 (zlib-rs)` 的安全流式 `gzip level 1 + Z_SYNC_FLUSH` 编码/解码器。
- `crates/vg-edge` & `crates/vg-origin`：双形态转发引擎（服务端透明旁路 + 可选本地发包模式）、`/__vg/capabilities` 能力探活与不兼容平滑降级透传、首轮含新附件骨架对齐（`X-VG-New-Blobs`）与显式基准确认（`X-VG-Ack-Base`）、客户端自带 `Content-Encoding` 默认安全直通、`409` 无感自动回退、兼容单向/双向计费的回程协商、Origin 多 `Host` 路由与重写。
- `crates/vg-cli`：`edge` / `origin` / `nginx-snippet` 命令与 A/B 双端口热切部署脚本。

**验收标准（含 5 组可复现 Benchmark 与混沌压测）**：
- [x] **端到端协议与混沌容错测试**：覆盖正常命中、Blob 抠图（含 `\/` 转义）、Prefix Delta、显式 `X-VG-Ack-Base` 同步、Origin 强杀重启 `409 missing-base` / `missing-blob` 零报错自愈、不兼容源站 `415` Fail-Closed 与能力探活自动降级透传、全文 `SHA-256` 篡改拦截（`vg-edge/tests/e2e_m1.rs` 27/27 全绿）。
- [x] **40 轮纯文本 Coding Agent 基准**（256 KiB 起步，每轮 +4 KiB）：实测去程 `13.32 MiB -> 20.52 KiB`（`664.7×` / 省流 `99.85%`），单轮全链路延迟 `p50=1.70ms / p95=2.12ms`（`< 3 ms`）。
- [x] **20 轮多模态 Agent 基准**（穿插 3 张 1.5 MiB 截图含 `\/` 转义）：实测稳态 17 轮 `58.67 MiB -> 0.83 KiB`，Edge `BaseCache` LZ4 加权内存仅 `5.6 KiB`（零图片原文常驻）。
- [x] **500 并发长会话内存压缩验证**（`32 MiB` Edge `BaseCache` 上限）：实测 `500/500` 全部 Delta 命中、`0` 重试、`~104.7 MiB` 原文骨架经 LZ4 压至 `9.11 MiB`（`11.5×` 内存节省）；后续真机阶段再补跑 `512 MiB` 长时间持久压测。
- [x] **双向计费全链路真实网卡账单验证（含 SSE 流式与工具调用）**：已在真实双 VPS（`DMIT 1C/2G Debian 13 bidirectional` ↔ `OVH 8C/32G AlmaLinux 10.3`，RTT `62 ms`，`origin_link_quic` + 公网 HTTPS/WSS Panel）完成全链路验证：10 轮真实源码 Coding Agent 去程稳态 **`118.8×`**、512 KiB 高熵截图 L1 抠图去重 **`2,342×`**（Edge `BaseCache` 零原图常驻）、5 个冷启动新会话 FastCDC 首轮 **`22.2×`**、真实 `gpt-6.2-sol` 4 轮流式 SSE 回程 `zstd(sse-v1)` + 15ms 微批 **`6.13×`**（帧数降 `4.2×~5.3×`，首字 0 卡顿），`eth0` `/proc/net/dev` 60s 账单汇总、DMIT RSS `42.6 MiB`、0 次 409 重试与 0 异常全部通过。

---

## M2：零偷流控制面 + 账单级观测 + 4 页 WebUI

**目标**：实现单二进制纳管多台前置/源站节点、秒级热改策略与 API Key 熔断、以及对照机房账单的真实省流可视化。

**核心交付物**：
- `crates/vg-panel`：逻辑解耦控制面（支持 `origin --with-panel` 内嵌与 `velogate panel` 独立部署）、SQLite WAL 持久化、Bootstrap Token 注册换发凭据、版本化配置热推与一键回滚、WSS 按需订阅代理、`rust-embed` 静态前端内嵌。
- `crates/vg-edge` & `crates/vg-origin` 协议增强：`409 missing-blob` 按缺失下标精准增量补传、Edge↔Origin HTTP/1.1 Keep-Alive 协议规范化（防上游 `HTTP/1.0` 误拆长连接）；直连模式 `103 Early Hints` 提前回传 `X-VG-Ack-Blobs` 留待 M3 长隧道一并联动优化。
- 账单级观测：Linux 回源 `getsockopt(TCP_INFO)` 精确单请求/共享连接采集 + `/proc/net/dev` 外网网卡增量采集 + Edge 本地 60s 预聚合 Zstd 上报 + 本地 5,000 条脱敏环形诊断缓冲（仅异常主动上报，正常明细按需拉流）。
- `web/`（HeroUI v3 Pro 4 大核心页面，总内嵌体积 `487 KB` gzip）：
  1. 省流账单总览（Overview）
  2. 节点管理与一键接入向导（Nodes）
  3. 按需拉流实时诊断与连接流量卡（Live Inspector）
  4. 策略与 API Key 秒级熔断中心（Policies & Kill-Switch）

**验收标准**：
- [x] 浏览器内可一键纳管多台混合计费（`out_only` / `bidirectional`）前置节点，热切换策略与 API Key 熔断秒级生效并支持版本回滚（已通过 `vg-panel::e2e_m2` 与真实双节点浏览器全流程交互验证）。
- [x] 总览页清晰呈现「原始流量 vs 压缩后应用层 vs 真实网卡 OUT」对比；Live Inspector 准确展示回源 `TCP_INFO` 连接流量卡（含 Keep-Alive 复连接追踪）与 6 段耗时瀑布，关闭页面后控制通道零冗余 OUT。

---

## M3：极致精细策略（逼近 200× 与极低包头）

**目标**：补齐冷启动、多分支、高并发 SSE 小包头与复用长隧道能力，压榨最后 2% 边缘成本并强化多源站高可用。

**核心交付物**：
- `crates/vg-sse`：SSE 微批合包器（`SseCoalescerBody`：首块零延迟直吐、可配时间/字节窗、关键事件 `[DONE]`/`message_stop`/`tool_use`/`error` 硬 flush）+ `: keep-alive` / `: ping` 心跳降频 + 独立实测白名单 `br`/`zstd` 流式支持 + 双向回程内置静态 Zstd 字典（`sse-v1` / `X-VG-Resp-Dict`）。
- `crates/vg-cache` & `vg-codec`：无会话头 `xxh3` 前缀指纹聚类 + 多基准选择；基于 `fastcdc 5.0` 的内容寻址分块 + 尾部 Delta 混合引擎（`x-vg-cdc+zstd` / `x-vg-skel+cdc+zstd` + `EdgeChunkIndex` 零原文索引 + `OriginChunkCache` + `409 missing-chunk` 自愈），一并解决超 4 MB 窗口上限、小内存 `BaseCache` 上限、中间编辑裁剪与新会话首轮公共 `system`/`tools` 去重。
- 传输与高可用：`origin-link` 常驻复用长隧道（HTTP/2 `origin_link_h2` + `quinn` QUIC `origin_link_quic` + 动态 Header 字典 + `postcard` 二进制紧凑帧 + 异步 `AckBlobs`/`HasBlobs` 控制帧）、多源站按会话键 HRW 一致性哈希与故障自动摘除恢复。
- `velogate doctor`：宿主机内核与网络栈体检（BBR/fq、文件句柄、TCP Timestamps、`rmem`/`wmem` 与硬件档位推荐，支持 `--json`）。

**验收标准**：
- [x] 新会话首轮公共提示词与多分支 Agent 场景下去程体积显著下降（CNB `m3_bench` 实测 9 组全新会话首轮 180 KiB 公共提示词经 QUIC `origin-link` + FastCDC 从 `1.58 MiB -> 15.29 KiB`，达 **`106.0×` / 省流 `99.06%`**）；80-token 高频 SSE 流开启 `15 ms` 微批合包后出站帧数从 **`90 -> 17`（降 `5.3×`）**、压缩后净荷从 `1107 B -> 594 B`（降 `46.3%`）且首字 0ms 直吐无卡顿。
- [x] 多源站场景下模拟单源站宕机（含强断已建 Keep-Alive 长连接）自动摘除，客户端零报错切换（`e2e_m3_multi_origin_consistent_hash_and_automatic_failover` 与 42/42 全量测试通过）。

---

## M3.5：真机生产打磨、安全加固与 WebUI 升级（`v0.1.1` – `v0.1.7`）

在 M1–M3 全部验收项完成并上线真实双 VPS（`DMIT ↔ OVH`）后，针对真实生产链路暴露的细节与运维体验补齐 5 项工程、安全与交互升级：

- [x] **跨发行版全静态发布与公网 WSS 修复（`v0.1.1` – `v0.1.2`）**：补齐 `amd64-musl` / `arm64-musl` 零依赖静态包构建、私有仓 Token 安装校验，并修复多加密后端并存时公网 `wss://` 的 Rustls `CryptoProvider` 初始化问题。
- [x] **双向回程 `zstd(sse-v1) → gzip` 流式转码与精确压缩前记账（`v0.1.3`）**：双计费前置对 `gzip` 白名单客户端自动启用回程 `zstd(sse-v1)` 省 IN + 边缘转流式 `gzip` 省 OUT，并通过 `X-VG-Raw-Down-Bytes` / HTTP Trailer / QUIC `RespStats` 精确采集压缩前明文字节。
- [x] **QUIC 真实传输层观测、零 502 平滑重启自愈与 4 段账单拆分（`v0.1.4`）**：接入 `quinn::Connection::stats()` 真实 UDP/数据报/STREAM & ACK 帧/丢包重传采集（动态切换 QUIC/TCP 连接流量卡）；Origin `SIGTERM` 优雅发送 `CONNECTION_CLOSE` 配合 Edge 自动重连重试消除源站重启首包 502；新增 `client_out_bytes` 4 段双向计费、稳态压缩比与多服务宿主机整机网卡 TX 隔离（含 SQLite 零停机列迁移）。
- [x] **生产安全与长期运维加固（`v0.1.5`）**：修复 A/B 热切旧槽退出误踢新槽 WSS 句柄的 `conn_id` 竞态；公网 Panel 新增防 Argon2 DoS 登录限流、HTTPS `Secure` Cookie、同源收紧与在线改密；QUIC 隧道升级 `AuthHelloV2`/`AuthOkV2` 双向挑战互认防 UDP 中间人；SQLite 新增每小时自动降采样（>7 天 60s→3600s）与过期清理机制（支持 30 天总览视图）。
- [x] **CCHP 级 WebUI 体验与按需回放升级（`v0.1.6`）**：Panel `/api/live/ws` 新增 `?backfill=50|200|500|2000` 按需回放（`ControlHub` 广播通道扩容至 `4096` 保持零空转偷流）；前端上线顶栏常驻健康胶囊、总览 KPI Sparkline 与省流贡献分布条、Live Inspector 8 快捷筛选胶囊/排序/列定制/全屏/CSV&JSON 导出与三标签侧滑抽屉（字段一键筛选与复制）、以及 Nodes 集群 5 项汇总条与卡片/表格双视图。
- [x] **现网全域名接入、A/B 启动同步加固与开源脱敏发布（`v0.1.7`）**：真实生产验证 10.7 小时 **6,515 次 AI 请求**去程 `6.44 GiB → 295.85 MiB`（`22.3×`，L1 抠图省 `2.92 GiB`）、回程 `664.61 MiB → 53.86 MiB`（`12.3×`），双向回源总流量直降 **`95.18%`**；`deploy/ab-switch.sh` 补齐 `systemd enable/disable` 同步根治宿主机重启后错槽 502，完成全仓库文档对齐与开源前私密域名清理。
