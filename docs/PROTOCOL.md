# 双端通信与压缩协议规范

本文定义 VeloGate 去程（Edge -> Origin）与回程（Origin -> Edge -> Client）的完整编解码流水线、能力探活与 HTTP 协议头契约、`409` 无感自愈状态机、单/双向计费决策矩阵与 M3 `origin-link` 隧道演进方案。

> **双形态通用协议**：本协议同时服务于 **服务端透明旁路模式**（`velogate edge` 挂在贵线前置 Nginx 后，客户端零改动）与 **可选本地发包模式（Local Agent Mode）**（`velogate edge` 运行在开发者本机或企业内网出口，配合远端 Origin 一并省去第一跳上行流量）。

---

## 1. 去程四级无损瘦身流水线（Edge -> Origin）

### L0：入口脱敏、快路径与内存硬边界
- **强制脱敏**：Edge 入口无条件清空外部自带的所有 `X-VG-*` 请求头（纵深防御，不依赖 Nginx）。
- **早拦截、阈值直通与客户端已有编码处理**：
  - 命中 Key 熔断策略时按规则强制透传/禁压（账号鉴权封禁由上游业务网关负责）；
  - 非写请求或 `Content-Length < min_compress_bytes`（默认 `16 KB`）直接透传；
  - 对于无 `Content-Length` 的 `Transfer-Encoding: chunked` 流式上传，先探测读取最多 `min_compress_bytes` 字节再决定直通还是继续读入压缩管线（兼容外层 Nginx 关闭 HTTP/2 或开启无缓冲上传的场景）；
  - **客户端自带 `Content-Encoding`（如 `gzip`/`br`/`zstd`）**：默认安全直通（`decode_client_encoding = false`，跳过 L1/L2，保持原始 `Content-Encoding` 与请求体字节不变）；开启 `decode_client_encoding = true` 后，Edge 对单层 `gzip`/`x-gzip`/`zstd`/`br` 请求体执行受 `max_decompressed_bytes` 约束的有界解压与溢写防护（防炸弹返回 `413`），再送入 L1/L2 流水线跨轮去重（未知或多层编码仍安全直通）。
- **内存硬上限 + 匿名溢写（Spill）**：全局限制 `max_inflight_body_bytes`（如 `128 MB`）；单包超 `spill_threshold_bytes`（如 `8 MB`）或池水位告急时，流式溢写到私有匿名临时文件（Linux `O_TMPFILE` 或创建即 `unlink`），连接结束自动回收，防 OOM 且不留磁盘明文。

### L1：强化版内容寻址附件抠图（Blob Dedup）
- **异步解耦**：正文 `>= 64 KB` 时卸载到独立阻塞线程池执行线性扫描与 `SHA-256` 计算，避免阻塞 Tokio 网络事件循环。
- **协议无关扫描（含转义兼容与污染防护）**：
  - `application/json`：单趟扫描 `>= 32 KB` 连续 Base64 字节段，兼容 `data:<mime>;base64,` 前缀以及旧 JSON 序列化器把 `/` 转义为 `\/` 的场景；结合字符分布与高熵启发式过滤，降低把超长无空格纯代码/日志误当 Base64 污染源站 Blob 缓存的概率（端到端全文 SHA-256 兜底，语义绝对无损）；
  - `multipart/form-data`：按 boundary 提取 `>= 32 KB` 文件分片。
- **Edge 零原文常驻、首轮骨架对齐与提前确认**：
  - Edge **不缓存附件原文**，仅维护轻量级「已确认源站 Blob 索引」（`(origin_id, tenant_scope, sha256) -> last_seen_ts`，约 64 B/条），512 MB 小内存前置也可追踪数十万附件；
  - **首轮骨架对齐（M1 必做）**：首次遇到未入库附件时，附件随正文内联发往 Origin（同请求内已命中的旧附件仍可照常切除），同时 Edge 通过 `X-VG-New-Blobs` 声明内联新附件的精确切点 `offset:len:sha256`。Origin 全文验真后无需重复运行启发式扫描，直接按切点核对各段 `SHA-256` 写入廉价大内存 LRU（默认 `4 GB`，`6 h` 空闲过期），并**由双端同步将“全部附件切除后的骨架”写入 `BaseCache`**，保证第 2 轮请求即可直接命中 Prefix Delta（若 `X-VG-New-Blobs` 任一切点校验失败，Origin 安全忽略该缓存提示，不影响正常转发）；
  - **Blob 提前确认（已由 M3 `origin-link` 控制帧落地，应对慢推理与并发同图）**：
    - HTTP/1.1 与 H2 路径由 Origin 在正式响应头中返回 `X-VG-Ack-Blobs`（原规划的直连 HTTP/1.1 `103 Early Hints` 已被更通用的 M3 长隧道控制帧替代）；
    - M3 `origin-link` QUIC 长隧道下由 Stream 0 控制帧即时异步回推 `AckBlobs`，并支持对超大单附件发起轻量 `HasBlobs` 存在性预探。

### L2：内存安全型多基准 Zstd Prefix Delta
- **会话键提取链**：
  1. 显式会话头（可热配优先级）：`x-claude-code-session-id`、`x-session-id`、`session_id`、`conversation_id`、`x-conversation-id` + 归一化路径；
  2. **无会话头前缀指纹聚类**：对不带会话头的普通 SDK，按 `tenant_scope = SHA-256(Authorization | x-api-key | ?key=)[0..8] + path` 严格租户隔离建桶（原生覆盖 OpenAI / Anthropic / Gemini 查询参数 Key），计算骨架前 `4 KB / 16 KB / 64 KB` 叠加 `512 KB / 1 MB / 2 MB / 4 MB` 深层采样 `xxh3_64` 指纹，在桶内精准区分超长上下文同源分支并选出重合度最高的已确认基准（基准确认态按 `origin_id` 独立追踪，多源站热切零误命中）。
- **多基准滑动窗口、显式入库确认与快速选基**：
  - **显式基准确认（`X-VG-Ack-Base`，M1 必做）**：Origin 仅在将本次去图后骨架实际写入 `BaseCache` 后返回 `X-VG-Ack-Base: <hex_sha256>`；Edge 仅将**已收到确认**的骨架纳入 Delta 候选集，从源头避免因 Origin 过载跳过缓存或校验忽略导致的盲猜 `409 missing-base`；
  - **多基准与双层选基**：每会话/桶保留最近 `K` 份（默认 `4`，可配至 `8`）已确认基准，解决并发子 Agent、工具重试与编辑历史回退导致的单基准失配。选基时优先对候选集做**最长公共前缀（Longest Common Prefix）快速比对**（针对纯追加多轮对话微秒级近 100% 命中），当头部发生微调或多分支偏移时由 `xxh3_64` 分段采样指纹兜底选出重合度最高的基准。
- **小内存安全编码与 `BaseCache` 压缩常驻**：
  - **Edge `BaseCache` LZ4 压缩存储（M1 必做）**：Edge 侧历史骨架不以明文常驻内存，而是经 `lz4_flex` 块压缩后存入 `moka`（按**压缩后实际字节**计费，200 KB 骨架压缩/解压耗时 `< 0.5 ms`），使 `128~192 MB` 低配前置的活跃会话容量直接扩容 **4×~6×**，显著缓解高并发长对话的 LRU 抖动（Origin 内存充裕默认存明文，可选开启 LZ4）；
  - 复用固定大小的 **`CCtx` / `DCtx` 上下文池**（与并发信号量槽位绑定），消除高频 `malloc/free` 内存碎片；
  - 动态窗口硬封顶：`window_log = clamp(next_pow2(base_len + skel_len), 18, max_window_log)`（1~2 GiB 小机默认 `max_window_log = 22` 即 4 MB 逻辑窗口，大机可配 `23~24`）；
  - 参数：`level = 1` + `EnableLongDistanceMatching(true)` + 帧头写入精确 `pledged_src_size`（防压缩炸弹）+ 负压缩保护（压后 `>= 98%` 放弃 Zstd 改发原始骨架）；
  - 并发信号量仅在压缩几毫秒内持槽，等待源站响应前立即归还；排队超 `compress_queue_timeout_ms`（默认 `1500 ms`）自动降级透传。
- **M3 超长上下文与冷启动优化：FastCDC + 尾部 Delta 混合引擎**：
  - 当超长 Agent 上下文（如 200k~1M Token）导致 `base_len + skel_len > 2^max_window_log`（触发 4 MB 窗口断崖）、出现中间消息裁剪/摘要压缩、或新会话首轮重复发送固定 CLI `system` prompt 与 MCP `tools` 定义时，纯字节级 `ref_prefix` 命中率会显著下降；
  - M3 引入基于 `fastcdc`（4~16 KB 变长块）的内容寻址分块混合引擎：Edge 对历史大块**仅存 32 B 块哈希索引（零原文常驻）**，Origin 存块，仅将未命中新块与紧凑块清单经 Zstd（或小窗尾部 Delta）发送，一举打破 4 MB 窗口上限、小内存 `BaseCache` 容量上限、中间编辑失配与冷启动重传四大瓶颈。

### L3：端到端验真与 409 无感自愈
- Origin 校验 `X-VG-Auth` -> 校验 `pledged_src_size <= max_decompressed_bytes`（默认 `64 MB`）-> 解压骨架 -> 按 `X-VG-Blobs` 拼回附件 -> **对最终完整还原正文计算 `SHA-256` 与 `X-VG-Body-SHA256` 逐字节比对** -> 若带 `X-VG-New-Blobs` 则校验切点入库并同步更新去图骨架缓存 -> 剥离全部 `X-VG-*` 头转发至目标业务网关 -> 在响应头（QUIC 隧道下并经 Stream 0 异步 `AckBlobs`）回传 `X-VG-Ack-Base` 与 `X-VG-Ack-Blobs`。
- 缺基准或缺附件时返回 `409 Conflict`（附 `X-VG-Retry` 与 `X-VG-Missing-Blobs`），Edge 利用仍保留在内存或匿名溢写文件中的原文静默自愈（全链路严格**最多自动重试 1 次**，防重试风暴），客户端零报错：
  - **外科式精细 409 自愈（按缺失维度最小化补传）**：
    - `missing-base` 命中 `x-vg-skel+delta+zstd`（含已抠图附件）时，降级重发 `x-vg-skel+zstd`（保留源站仍命中的多 MB 附件，不再重传大图）；
    - `missing-blob` 仅部分附件缺失时，仅清理缺失下标并重传缺失附件（其余保持抠图占位）；
    - `missing-chunk` 仅部分 FastCDC 块缺失时，仅淘汰缺失下标并重编局部 `x-vg-[skel+]cdc+zstd`（保留其余已命中分块与抠图）；
    - 若任一精细补传遭遇二次 409（如源站中途重启），统一兜底为自包含整包 `x-vg-zstd`，确保内部 `409` 永不外泄给客户端。

---

## 2. V1 HTTP 复用协议头契约

### 2.1 Fail-Closed `Content-Encoding` 枚举
使用专属自定义编码标识，确保不兼容或版本回滚的源站直接返回 `415 Unsupported Media Type`，绝不把残缺骨架转发给上游模型（注：之所以不直接复用 RFC 9842 标准 `dcz`，是因为 VeloGate 叠加了 L1 附件抠图骨架，专属 `x-vg-*` 标识可彻底杜绝中间代理/CDN 或老版本源站误解压放行残缺骨架造成扣费资损）：

| `Content-Encoding` | 含义 |
|---|---|
| `x-vg-zstd` | 整包普通 Zstd（首轮冷启动 / 409 回退） |
| `x-vg-delta+zstd` | 未抠图，Zstd Prefix Delta 压缩 |
| `x-vg-skel+zstd` | 已抠图骨架 + 普通 Zstd |
| `x-vg-skel+delta+zstd` | 已抠图骨架 + Zstd Prefix Delta |
| `x-vg-cdc+zstd` | 未抠图，M3 FastCDC 内容寻址分块 + Zstd（冷启动/超窗/中段编辑） |
| `x-vg-skel+cdc+zstd` | 已抠图骨架 + M3 FastCDC 内容寻址分块 + Zstd |
| `x-vg-skel` | 已抠图骨架（未压缩，命中负压缩保护） |

### 2.2 能力探活与自动降级透传（`GET /__vg/capabilities`）
为支撑多版本灰度升级、可选特性协商以及本地发包模式直连普通上游 API，Origin 提供受 `X-VG-Auth`（或 mTLS）保护的轻量探活端点 `GET /__vg/capabilities`，返回 `200 OK` JSON：

```json
{
  "protocol_version": 1,
  "encodings": ["x-vg-zstd", "x-vg-delta+zstd", "x-vg-skel+zstd", "x-vg-skel+delta+zstd", "x-vg-cdc+zstd", "x-vg-skel+cdc+zstd", "x-vg-skel"],
  "features": ["blob_dedup", "new_blobs_align", "ack_base", "missing_blob_retry", "fastcdc", "sse_microbatch", "origin_link", "resp_dict", "compact_chunk_ack"],
  "resp_dicts": ["sse-v1"],
  "max_decompressed_bytes": 67108864
}
```

- **特性交集协商**：Edge 启动时及后台定时（默认每 `60 s`，或重连/收到 `415` 后）拉取能力清单，按双端交集动态开关 `X-VG-New-Blobs`、`missing-blob` 增量补传、回程静态字典 ID、`sse_microbatch`、`origin_link` 与 `fastcdc`，升级无需人工对齐版本。
- **不兼容平滑降级透传**：若目标端未部署 Origin（探活返回 `404`/`405` 或非合法响应），或在灰度回滚期间收到 `415`，Edge 自动将目标标记为“普通兼容上游”并切换为**无 `x-vg-*` 原文直通模式**（后台低频重探直至恢复），确保 Fail-Closed 零残包且兼容任意标准 AI API 上游。

### 2.3 内部控制头（Edge 注入，Origin 还原后立刻剥离）

| Header | 方向 | 说明 |
|---|---|---|
| `X-VG-Auth` | Edge -> Origin | 节点认证凭据（HMAC-SHA256 时间戳签名，或 mTLS 替代） |
| `X-VG-Node-Id` | Edge -> Origin | 前置节点 ID |
| `X-VG-Req-Id` | Edge -> Origin | ULID 全链路请求追踪 ID |
| `X-VG-Body-SHA256` | Edge -> Origin | **完整原始请求体** SHA-256（强制逐字节验真） |
| `X-VG-Skel-SHA256` | Edge -> Origin | 骨架 SHA-256（抠图时必填） |
| `X-VG-Base-SHA256` | Edge -> Origin | Delta 基准骨架 SHA-256（差分时必填，须为已收到 `X-VG-Ack-Base` 确认的基准） |
| `X-VG-Blobs` | Edge -> Origin | 已切除附件的拼回切点 `offset:len:sha256,...`（多附件时用 base64url 紧凑二进制编码） |
| `X-VG-New-Blobs` | Edge -> Origin | 正文内联的新附件切点 `offset:len:sha256,...`（可选；供 Origin 零重新扫描校验入库并与 Edge 对齐去图骨架缓存） |
| `X-VG-Orig-Host` | Edge -> Origin | HTTP/2 (`origin_link_h2`) 隧道下透传下游原始 `Host` 供 Origin `[[origin.routes]]` 多域名路由匹配（Origin 转发上游前自动剥离） |
| `X-VG-Resp-Pref` | Edge -> Origin | 告知源站回程编码偏好：`raw` / `gzip:1` / `br:4` / `zstd:1` + 可选 `;dict=<id>`、`;batch=12,1536`、`;ka=15`（心跳降频秒数）与 `;cack=1`（开启 3 字节紧凑块确认） |
| `X-VG-Resp-Dict` | Origin -> Edge | 确认本次回程实际启用的静态 Zstd 字典 ID（Origin 不识别请求字典时省略该头并降级回无字典 `zstd:1`） |
| `X-VG-Raw-Down-Bytes` | Origin -> Edge | 精确上报回程压缩前原始明文字节数（已知长度走响应头、HTTP/1.1 & H2 流式走 `Trailer` 配合 Edge 注入 `TE: trailers`，QUIC 走 Stream 0 `ControlFrame::RespStats`；Edge 拦截消费后剥离不透传客户端） |
| `X-VG-Retry` | Origin -> Edge | 随 `409 Conflict` 返回：`missing-base` / `missing-blob` / `missing-chunk` / `hash-mismatch` |
| `X-VG-Missing-Blobs` | Origin -> Edge | `missing-blob` 时精确列出缺失附件下标，避免整批失效并支持 M2 精细增量补传 |
| `X-VG-Missing-Chunks` | Origin -> Edge | `missing-chunk` 时精确列出缺失 FastCDC 块下标，供 Edge 精准清理 `EdgeChunkIndex` 并外科式局部补传 |
| `X-VG-Ack-Base` | Origin -> Edge | 显式确认本次已实际写入 Origin `BaseCache` 的去图骨架 `SHA-256`，供 Edge 标记可引用基准（未存则省略） |
| `X-VG-Ack-Blobs` | Origin -> Edge | 确认本次已成功入库的附件摘要，供 Edge 更新索引（HTTP/H2 随正式响应头返回，QUIC `origin-link` 下经 Stream 0 异步 `AckBlobs` 即时回推） |
| `X-VG-Ack-Chunks` | Origin -> Edge | 确认本次已成功入库 Origin `ChunkCache` 的 FastCDC 分块摘要；协商 `compact_chunk_ack`（`;cack=1`）时压缩为 3 字节 `all`，彻底消除大上下文 HTTP/2 响应头膨胀 |

### 2.4 端到端时序与 409 自愈流程

```mermaid
sequenceDiagram
    participant C as Client
    participant NX as Edge Nginx
    participant E as VeloGate Edge
    participant O as VeloGate Origin
    participant GW as Upstream AI Gateway

    C->>NX: POST /v1/messages (1.2 MB)
    NX->>E: 127.0.0.1:18080 (原样 Body)
    E->>E: 抠图 + 多基准 Zstd Prefix Delta (压至 ~6-20 KB)
    E->>O: POST (x-vg-skel+delta+zstd, X-VG-*)
    alt 正常命中
        O->>O: 验压缩炸弹 -> 解压 -> 拼回 Blob -> 验全文 SHA-256
        O->>GW: 完整原始请求 (已剥离 X-VG-*)
        GW-->>O: SSE 响应流
        O-->>E: 按 X-VG-Resp-Pref 返回 + X-VG-Ack-Base / X-VG-Ack-Blobs
        E-->>NX: 按回程策略流式写出
        NX-->>C: 无缓冲实时流式吐字
    else 源站重启或淘汰缓存
        O-->>E: 409 Conflict (X-VG-Retry: missing-base / missing-blob)
        E->>E: 清理失效索引，静默重发 (M1 整包 / M2 missing-blob 精准补传)
        E->>O: POST (x-vg-zstd 或精准补传骨架)
        O->>O: 解压 -> 验全文 SHA-256 -> 重建缓存
        O->>GW: 完整原始请求
        GW-->>O: SSE 响应流
        O-->>E: 200 OK
        E-->>NX: 200 OK
        NX-->>C: 客户端全程零报错
    end
```

---

## 3. 回程精细策略与单/双向计费统一

### 3.1 安全编码分级策略（防 `br`/`zstd` 流式假死）
1. **API Key 熔断表（最高优先）**：命中熔断 Key 立即强制 `identity`（明文），秒级推送全网生效，专治伪造官方 SDK UA 却不解压的二级中转。
2. **默认稳妥流式基线（SSE）**：对白名单 UA（官方 Python/Node SDK、主流 AI CLI、okhttp 等）默认仅开 **`gzip level 1 + Z_SYNC_FLUSH`**，兼顾 5×~27× 压缩比与最高流式兼容性。
3. **进阶算法独立白名单**：`zstd` / `br` 对 SSE 仅在独立实测支持逐块流式解压的客户端白名单内开启；对非流式整包 `application/json` 响应则可安全切换更高压缩档位（`br q=4` / `zstd l=3`）。

### 3.2 单向 / 双向计费统一决策矩阵
每个 Edge 节点只需配置 `billing_mode: out_only | bidirectional`，源站完全无状态跟随 `X-VG-Resp-Pref`：

| 场景 | Edge `billing_mode` | `X-VG-Resp-Pref` | Edge 回程动作 | 收益 |
|---|---|---|---|---|
| 客户端命中 `br`/`zstd` 实测白名单，或单向计费命中 `gzip` 白名单 | `out_only` 或 `bidirectional` | `<client_enc>`（开微批时附 `;batch=...`） | **零解压直接流式透传**（通过 `X-VG-Raw-Down-Bytes` / Trailer / `RespStats` 精确记账压缩前明文字节） | 双向省 IN+OUT；单向省 Edge 压缩 CPU（特别适合低配前置） |
| 客户端命中 `gzip` 白名单且源站支持 `sse-v1` 字典 | `bidirectional` | `zstd:1;dict=sse-v1;batch=...` | **实时流式转码 `zstd(sse-v1) → gzip`**（`Z_SYNC_FLUSH`） | 回程 IN 吃满 `zstd(sse-v1)` 高压缩比，回程 OUT 继续吐 `gzip` 省双计费出站 |
| 客户端需吐明文 | `out_only` | `raw` | 原样流式透传 | IN 免费，零延迟与 CPU |
| 客户端需吐明文 | `bidirectional` | `zstd:1`（可选 `;dict=<id>`） | **Edge 流式解压后吐明文** | 省掉双向机 80%~95% 回程 IN |

> **透明代理的物理边界说明**：在 `bidirectional` 双向计费前置上，服务端透明旁路模式优化的是 `Edge -> Origin` 去程 OUT、`Origin -> Edge` 回程 IN 与 `Edge -> Client` 回程 OUT；若外部客户端 SDK 未自行压缩请求体，第一跳 `Client -> Edge` 的上行 IN 流量属于透明代理无法干预的物理边界（若业务允许部署在终端侧，可将 `velogate edge` 切为**本地发包模式**直连远端 Origin，一并省去第一跳上行流量）。

### 3.3 SSE 微批合包与心跳抑制（M3 可开关）
- **首块零缓冲直吐**：首个 SSE chunk 立即 flush，保证零 TTFT 增量；
- **微批聚合窗**：后续 chunk 按 `max_delay_ms`（默认 `15~20 ms`，`0` 为关闭）或 `max_bytes`（默认 `1536 B`）先到先 flush，显著压低 TCP/TLS 包头放大并提高压缩滑动窗口命中率；
- **关键事件硬触发**：遇 `[DONE]`、`event: message_stop`、`event: error`、`finish_reason`、EOF 立即 flush；
- **心跳降频**：`: keep-alive` / `: ping` 注释行按 `keepalive_min_interval_s`（默认 `15 s`）合并节流。

### 3.4 内部回程预训练静态 Zstd 字典（M3，可选提前至 M2）
- 针对双向回程（`Origin -> Edge` 的 `zstd:1` 流）中**短回复、密集 tool-call 小响应及 SSE 前几帧**因滑动窗口未热身导致的 JSON 外壳压缩率偏低问题，双端内置版本化只读静态 Zstd 字典（约 `64~112 KB`，基于主流 OpenAI / Anthropic / Gemini JSON 与 SSE chunk 样本训练）；
- Edge 通过 `X-VG-Resp-Pref: zstd:1;dict=<id>` 声明支持的字典 ID；Origin 若命中本地字典则以该字典初始化 `CCtx` 并在响应头回传 `X-VG-Resp-Dict: <id>`，不识别时自动静默降级为无字典 `zstd:1` 且不带 `X-VG-Resp-Dict`，实现前后向无损兼容；
- 静态字典全局只读共享，几乎零额外连接内存开销，可将短响应回程压缩率进一步提升约 `20%~40%`。

---

## 4. V2 传输后端：`origin-link` 复用长隧道（M3）

在保持上层编解码器、全文 `SHA-256` 验真与 `409` 自愈语义完全不变的前提下，新增可选长隧道后端：
- Edge 与 Origin 间维持常驻 TLS 1.3 + HTTP/2（`h2`）或 QUIC（`quinn`）多路复用连接；
- 建连握手一次完成 **TLS 1.3 信道绑定双向 HMAC 互认**（`AuthHelloV3`/`AuthOkV3` 将 `quinn` TLS 1.3 导出的 32 字节 EKM 纳入双向签名，彻底免疫跨连接中间人中继攻击；Origin 向后兼容 `AuthHelloV2`/`AuthHello` 支持零中断滚动升级）；
- 静态 + 动态高频请求头字典编码（`Authorization`、`User-Agent`、API 版本头压为 2 字节 ID）；
- 二进制紧凑帧头（`postcard`）+ 短 Blob ID / 原始 32 字节摘要，将元数据压至几十字节级，冲击 150×~200× 综合去程压缩比；
- 内置控制帧支持 Origin 入库后即时异步回推 `AckBlobs`（取代 `103 Early Hints`）、流结束后经 Stream 0 回报精确压缩前明文字节的 `RespStats`，并支持对超大单附件（如 `>= 2 MiB`）发起轻量 `HasBlobs` 预探；
- **零 502 平滑重启与断链自愈（`v0.1.4`）**：Origin 收到 `SIGTERM`/`SIGINT` 时主动发送 QUIC `CONNECTION_CLOSE`（reason = `origin-restart`）并短暂等待清空；Edge 侧将 QUIC keepalive 收紧至 `5 s` / 空闲超时 `15 s`，在 Stream 0 控制流关闭时立即剔除陈旧会话，并在发送请求前遭遇旧隧道失效（尚未收到任何响应头）时**自动重连并静默重试 1 次**，确保源站重启升级期间客户端零 `502 Bad Gateway`。
