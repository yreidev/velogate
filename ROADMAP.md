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
- [ ] **端到端协议与混沌容错测试**：覆盖正常命中、Blob 抠图（含 `\/` 转义）、Prefix Delta、显式 `X-VG-Ack-Base` 同步、Origin 强杀重启 `409 missing-base` / `missing-blob` 零报错自愈、不兼容源站 `415` Fail-Closed 与能力探活自动降级透传、全文 `SHA-256` 篡改拦截。
- [ ] **40 轮纯文本 Coding Agent 基准**（256 KiB 起步，每轮 +4 KiB）：去程压缩比 `>= 98%~99%`，单轮额外代理延迟 `< 3 ms`。
- [ ] **20 轮多模态 Agent 基准**（穿插多张 2~5 MB 截图/PDF）：验证 L1 抠图 + 零原文索引相比整包字典方案在内存与去程体积上数量级领先。
- [ ] **500 并发长会话 + `512 MiB` 内存硬限压测**：持续运行无 OOM、无 RSS 泄漏、LZ4 `BaseCache` 命中率稳定、零残包放行。
- [ ] **双向计费全链路账单验证（含 SSE 流式与工具调用）**：统计真实网卡 `/proc/net/dev` IN+OUT，验证双端总流量显著低于仅优化去程的方案。

---

## M2：零偷流控制面 + 账单级观测 + 4 页 WebUI

**目标**：实现单二进制纳管多台前置/源站节点、秒级热改策略与 API Key 熔断、以及对照机房账单的真实省流可视化。

**核心交付物**：
- `crates/vg-panel`：逻辑解耦控制面（支持 `origin --with-panel` 内嵌与 `velogate panel` 独立部署）、SQLite WAL 持久化、Bootstrap Token 注册换发凭据、版本化配置热推与一键回滚、WSS 按需订阅代理、`rust-embed` 静态前端内嵌。
- `crates/vg-edge` & `crates/vg-origin` 协议增强：直连模式 `103 Early Hints` 提前回传 `X-VG-Ack-Blobs`、`409 missing-blob` 按缺失下标精准增量补传。
- 账单级观测：Linux 回源 `getsockopt(TCP_INFO)` 采集 + `/proc/net/dev` 外网网卡增量采集 + Edge 本地 60s 预聚合 Zstd 上报 + 本地环形诊断缓冲（仅异常主动上报，正常明细按需拉流）。
- `web/`（4 大核心页面）：
  1. 省流账单总览（Overview）
  2. 节点管理与一键接入向导（Nodes）
  3. 按需拉流实时诊断与连接流量卡（Live Inspector）
  4. 策略与 API Key 秒级熔断中心（Policies & Kill-Switch）

**验收标准**：
- [ ] 浏览器内可一键纳管多台混合计费（`out_only` / `bidirectional`）前置节点，热切换策略与 API Key 熔断秒级生效。
- [ ] 总览页清晰呈现「原始流量 vs 压缩后应用层 vs 真实网卡 OUT」对比；Live Inspector 准确展示回源 `TCP_INFO` 连接流量卡与 6 段耗时瀑布，关闭页面后控制通道零冗余 OUT。

---

## M3：极致精细策略（逼近 200× 与极低包头）

**目标**：补齐冷启动、多分支、高并发 SSE 小包头与复用长隧道能力，压榨最后 2% 边缘成本并强化多源站高可用。

**核心交付物**：
- `crates/vg-sse`：SSE 微批合包器（首块零延迟直吐、可配时间/字节窗、关键事件硬 flush）+ `: keep-alive` 心跳降频 + 独立实测白名单 `br`/`zstd` 流式支持 + 双向回程内部静态 Zstd 字典（`X-VG-Resp-Dict`）。
- `crates/vg-cache` & `vg-codec`：无会话头 `xxh3` 前缀指纹聚类 + 多基准选择；基于 `fastcdc` 的内容寻址分块 + 尾部 Delta 混合引擎（一并解决超 4 MB 窗口上限、小内存 `BaseCache` 上限、中间编辑裁剪与新会话首轮公共 `system`/`tools` 去重）。
- 传输与高可用：`origin-link` 常驻复用长隧道（`h2` / `quinn` QUIC + Header 字典 + 二进制紧凑帧 + 异步 `AckBlobs`/`HasBlobs` 控制帧）、多源站按会话键一致性哈希与故障自动摘除。
- `velogate doctor`：宿主机内核与网络栈体检（BBR/fq、文件句柄、TCP Timestamps、`rmem`/`wmem`）。

**验收标准**：
- [ ] 新会话首轮公共提示词与多分支 Agent 场景下去程体积进一步显著下降；长 SSE 响应出站 TCP 段数与 L3 包头显著降低且体感无卡顿。
- [ ] 多源站场景下模拟单源站宕机自动摘除，客户端零报错切换。
