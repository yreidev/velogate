# 双端通信与压缩协议规范

本文定义 VeloGate 去程（Edge -> Origin）与回程（Origin -> Edge -> Client）的完整编解码流水线、HTTP 协议头契约、`409` 无感自愈状态机、单/双向计费决策矩阵与 M3 `origin-link` 隧道演进方案。

---

## 1. 去程四级无损瘦身流水线（Edge -> Origin）

### L0：入口脱敏、快路径与内存硬边界
- **强制脱敏**：Edge 入口无条件清空外部自带的所有 `X-VG-*` 请求头（纵深防御，不依赖 Nginx）。
- **早拦截与阈值直通**：
  - 命中黑名单/异常 Key 规则时直接在 Edge 拒绝，`0 B` 回源；
  - 非写请求或 `Content-Length < min_compress_bytes`（默认 `16 KB`）直接透传；
  - 对于无 `Content-Length` 的 `Transfer-Encoding: chunked` 流式上传，先探测读取最多 `min_compress_bytes` 字节再决定直通还是继续读入压缩管线（兼容外层 Nginx 关闭 HTTP/2 或开启无缓冲上传的场景）。
- **内存硬上限 + 匿名溢写（Spill）**：全局限制 `max_inflight_body_bytes`（如 `128 MB`）；单包超 `spill_threshold_bytes`（如 `8 MB`）或池水位告急时，流式溢写到私有匿名临时文件（Linux `O_TMPFILE` 或创建即 `unlink`），连接结束自动回收，防 OOM 且不留磁盘明文。

### L1：强化版内容寻址附件抠图（Blob Dedup）
- **异步解耦**：正文 `>= 64 KB` 时卸载到独立阻塞线程池执行线性扫描与 `SHA-256` 计算，避免阻塞 Tokio 网络事件循环。
- **协议无关扫描（含转义兼容与污染防护）**：
  - `application/json`：单趟扫描 `>= 32 KB` 连续 Base64 字节段，兼容 `data:<mime>;base64,` 前缀以及旧 JSON 序列化器把 `/` 转义为 `\/` 的场景；结合字符分布与高熵启发式过滤，降低把超长无空格纯代码/日志误当 Base64 污染源站 Blob 缓存的概率（端到端全文 SHA-256 兜底，语义绝对无损）；
  - `multipart/form-data`：按 boundary 提取 `>= 32 KB` 文件分片。
- **Edge 零原文常驻**：
  - Edge **不缓存附件原文**，仅维护轻量级「已确认源站 Blob 索引」（`(origin_id, tenant_scope, sha256) -> last_seen_ts`，约 64 B/条），512 MB 小内存前置也可追踪数十万附件；
  - 首次遇到附件时随正文发往 Origin，Origin 用廉价大内存 LRU（默认 `4 GB`，`6 h` 空闲过期）存原文并在响应头 `X-VG-Ack-Blobs` 确认入库，后续轮次命中索引即直接切除为纯文本**骨架（Skeleton）**。

### L2：内存安全型多基准 Zstd Prefix Delta
- **会话键提取链**：
  1. 显式会话头（可热配优先级）：`x-claude-code-session-id`、`x-session-id`、`session_id`、`conversation_id`、`x-conversation-id` + 归一化路径；
  2. **无会话头前缀指纹聚类**：对不带会话头的普通 SDK，按 `SHA-256(Authorization)[0..8] + path` 严格租户隔离建桶，计算骨架前 `4 KB / 16 KB / 64 KB` 与采样块 `xxh3_64` 指纹，在桶内自动匹配重合度最高的历史骨架作为基准。
- **多基准滑动窗口**：每会话/桶保留最近 `K` 份（默认 `4`）基准，解决并发子 Agent、工具重试与编辑历史回退导致的单基准失配。
- **小内存安全编码**：
  - 复用固定大小的 **`CCtx` / `DCtx` 上下文池**（与并发信号量槽位绑定），消除高频 `malloc/free` 内存碎片；
  - 动态窗口硬封顶：`window_log = clamp(next_pow2(base_len + skel_len), 18, max_window_log)`（1~2 GiB 小机默认 `max_window_log = 22` 即 4 MB 逻辑窗口，大机可配 `23~24`）；
  - 参数：`level = 1` + `EnableLongDistanceMatching(true)` + 帧头写入精确 `pledged_src_size`（防压缩炸弹）+ 负压缩保护（压后 `>= 98%` 放弃 Zstd 改发原始骨架）；
  - 并发信号量仅在压缩几毫秒内持槽，等待源站响应前立即归还；排队超 `compress_queue_timeout_ms`（默认 `1500 ms`）自动降级透传。
- **M3 冷启动公共块优化**：基于 `fastcdc` 变长分块或公共只读块缓存，让新会话第 1 轮重复发送的几十 KB 固定 CLI `system` prompt 与 MCP `tools` 定义同样实现近 0 重传。

### L3：端到端验真与 409 无感自愈
- Origin 校验 `X-VG-Auth` -> 校验 `pledged_src_size <= max_decompressed_bytes`（默认 `64 MB`）-> 解压骨架 -> 按 `X-VG-Blobs` 拼回附件 -> **对最终完整还原正文计算 `SHA-256` 与 `X-VG-Body-SHA256` 逐字节比对** -> 剥离全部 `X-VG-*` 头转发至目标业务网关。
- 缺基准或缺附件时返回 `409 Conflict`（附 `X-VG-Retry` 与 `X-VG-Missing-Blobs`），Edge 清理失效记录并用仍保留在内存或匿名溢写文件中的原文静默重发一次普通 Zstd（最多自动重试 1 次），客户端零报错。

---

## 2. V1 HTTP 复用协议头契约

### 2.1 Fail-Closed `Content-Encoding` 枚举
使用专属自定义编码标识，确保不兼容或版本回滚的源站直接返回 `415 Unsupported Media Type`，绝不把残缺骨架转发给上游模型：

| `Content-Encoding` | 含义 |
|---|---|
| `x-vg-zstd` | 整包普通 Zstd（首轮冷启动 / 409 回退） |
| `x-vg-delta+zstd` | 未抠图，Zstd Prefix Delta 压缩 |
| `x-vg-skel+zstd` | 已抠图骨架 + 普通 Zstd |
| `x-vg-skel+delta+zstd` | 已抠图骨架 + Zstd Prefix Delta |
| `x-vg-skel` | 已抠图骨架（未压缩，命中负压缩保护） |

### 2.2 内部控制头（Edge 注入，Origin 还原后立刻剥离）

| Header | 方向 | 说明 |
|---|---|---|
| `X-VG-Auth` | Edge -> Origin | 节点认证凭据（HMAC-SHA256 时间戳签名，或 mTLS 替代） |
| `X-VG-Node-Id` | Edge -> Origin | 前置节点 ID |
| `X-VG-Req-Id` | Edge -> Origin | ULID 全链路请求追踪 ID |
| `X-VG-Body-SHA256` | Edge -> Origin | **完整原始请求体** SHA-256（强制逐字节验真） |
| `X-VG-Skel-SHA256` | Edge -> Origin | 骨架 SHA-256（抠图时必填） |
| `X-VG-Base-SHA256` | Edge -> Origin | Delta 基准骨架 SHA-256（差分时必填） |
| `X-VG-Blobs` | Edge -> Origin | 切点坐标 `offset:len:sha256,...`（多附件时用 base64url 紧凑二进制编码） |
| `X-VG-Resp-Pref` | Edge -> Origin | 告知源站回程编码偏好：`raw` / `gzip:1` / `br:4` / `zstd:1` + 可选 `;batch=20,1536` |
| `X-VG-Retry` | Origin -> Edge | 随 `409 Conflict` 返回：`missing-base` / `missing-blob` / `hash-mismatch` |
| `X-VG-Missing-Blobs` | Origin -> Edge | `missing-blob` 时精确列出缺失附件下标，避免整批失效 |
| `X-VG-Ack-Blobs` | Origin -> Edge | 确认本次已成功入库的附件摘要，供 Edge 更新索引 |

### 2.3 端到端时序与 409 自愈流程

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
        O-->>E: 按 X-VG-Resp-Pref 返回 + X-VG-Ack-Blobs
        E-->>NX: 按回程策略流式写出
        NX-->>C: 无缓冲实时流式吐字
    else 源站重启或淘汰缓存
        O-->>E: 409 Conflict (X-VG-Retry: missing-base / missing-blob)
        E->>E: 清理失效索引，静默重发普通 Zstd 整包
        E->>O: POST (x-vg-zstd)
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
| 客户端命中回程压缩 | `out_only` 或 `bidirectional` | `<client_enc>`（双向且开微批时附 `;batch=...`） | **零解压直接流式透传** | 双向省 IN+OUT；单向省 Edge 压缩 CPU（特别适合低配前置） |
| 客户端需吐明文 | `out_only` | `raw` | 原样流式透传 | IN 免费，零延迟与 CPU |
| 客户端需吐明文 | `bidirectional` | `zstd:1` | **Edge 流式解压后吐明文** | 省掉双向机 80%~95% 回程 IN |

### 3.3 SSE 微批合包与心跳抑制（M3 可开关）
- **首块零缓冲直吐**：首个 SSE chunk 立即 flush，保证零 TTFT 增量；
- **微批聚合窗**：后续 chunk 按 `max_delay_ms`（默认 `15~20 ms`，`0` 为关闭）或 `max_bytes`（默认 `1536 B`）先到先 flush，显著压低 TCP/TLS 包头放大并提高压缩滑动窗口命中率；
- **关键事件硬触发**：遇 `[DONE]`、`event: message_stop`、`event: error`、`finish_reason`、EOF 立即 flush；
- **心跳降频**：`: keep-alive` / `: ping` 注释行按 `keepalive_min_interval_s`（默认 `15 s`）合并节流。

---

## 4. V2 传输后端：`origin-link` 复用长隧道（M3）

在保持上层编解码器、全文 `SHA-256` 验真与 `409` 自愈语义完全不变的前提下，新增可选长隧道后端：
- Edge 与 Origin 间维持常驻 TLS 1.3 + HTTP/2（`h2`）或 QUIC（`quinn`）多路复用连接；
- 建连握手一次完成节点认证（省掉每请求 `X-VG-Auth`）；
- 静态 + 动态高频请求头字典编码（`Authorization`、`User-Agent`、API 版本头压为 2 字节 ID）；
- 二进制紧凑帧头（`postcard`）+ 短 Blob ID / 原始 32 字节摘要，将元数据压至几十字节级，冲击 150×~200× 综合去程压缩比。
