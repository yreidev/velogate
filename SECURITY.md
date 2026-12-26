# Security & Reliability Invariants

VeloGate 处于 AI API 生产流量关键路径上，任何编码错误、缓存串话或内存失控都可能直接造成上游资损、隐私泄露或线上中断。本文定义全项目必须守住的安全与稳定性硬边界。

---

## 生产上线硬边界检查清单（`v0.1.6` 已全部落地并验真）

### 1. 防伪造与信任边界隔离
- [x] **入口强制脱敏**：Edge 入口无论外层 Nginx 是否清理，一律无条件剥离外部请求自带的所有 `X-VG-*` 头。
- [x] **双端强认证与双向挑战互认**：HTTP/H2 路径强制使用时间戳 HMAC-SHA256 签名（恒定时间比对 `subtle`）；QUIC `origin-link` 隧道升级为 **`AuthHelloV2`/`AuthOkV2` 16 字节随机 nonce 双向 HMAC-SHA256 挑战互认**防 UDP 中间人；Origin 还原后立刻剥离全部 `X-VG-*` 头，对业务网关完全透明。
- [x] **控制通道与公网面板加固**：Edge 注册使用的 Bootstrap Token 为一次性/短效令牌，注册成功后换发独立节点凭据；面板管理员密码使用 `argon2`（在阻塞线程池校验）并支持在线改密；`/api/auth/login` 与 `/api/nodes/register` 内置按 IP 滑动窗口防爆破限流（10 分钟 8 次失败锁 5 分钟返回 `429` + `Retry-After` 防 Argon2 CPU DoS）；HTTPS 场景自动启用 `HttpOnly; Secure; SameSite=Lax` Cookie 并收紧为同源策略（无通配 CORS）。
- [x] **租户隔离（防压缩侧信道）**：Delta 会话缓存、无会话头前缀聚类桶、FastCDC 块缓存及 Blob 索引均严格按租户标识（`SHA-256(Authorization)[0..8]`）隔离，杜绝跨租户 CRIME/BREACH 类压缩率侧信道与缓存投毒。

### 2. 防资损（绝不向 AI 上游发送残缺请求）
- [x] **Fail-Closed 编码标识**：去程压缩请求必须使用自定义 `Content-Encoding`（`x-vg-*`）；若源站版本不兼容或配置回滚，必然返回 `415 Unsupported Media Type`，绝不会把缺图骨架误当正常正文发往上游模型扣费。
- [x] **端到端全文 `SHA-256` 验真**：Origin 完成解压与 Blob/Chunk 拼装后，必须对完整还原后的请求体计算 `SHA-256`，与 `X-VG-Body-SHA256` 逐字节一致才允许放行；不一致直接拒绝并回退。
- [x] **防 POST 重复重试**：配套 Nginx 片段显式关闭 `proxy_cache` 与 `proxy_next_upstream`，防止 Nginx 自动重试非幂等模型调用导致双倍扣费。

### 3. 防压缩炸弹与小内存 OOM
- [x] **压缩炸弹拦截**：Zstd 帧头强制写入 `pledged_src_size`，Origin 解压前先校验 `<= max_decompressed_bytes`（默认 `64 MiB`），并对流式解压输出做字节硬上限计数。
- [x] **小内存窗口与池化**：Edge 固定复用 `CCtx`/`DCtx` 上下文池，配合 `mimalloc` 积极归还物理页，并对 `max_window_log` 设硬上限（1~2 GiB 机默认 `22` 即 4 MB 窗口），杜绝小内存前置 OOM。
- [x] **按字节缓存预算 + 匿名落盘**：缓存严格按实际字节数（`moka` `weigher`）而非条数淘汰；突发超大上传超阈值时流式溢写至私有匿名临时文件（Linux `O_TMPFILE` 或创建即 `unlink`），连接释放自动回收且不留磁盘明文残留。

### 4. 防延迟雪崩、流式假死与数据隐私
- [x] **压缩背压降级**：并发压缩槽位仅在 CPU 压缩几毫秒内持槽，等待上游前立刻释放；排队超 `compress_queue_timeout_ms`（默认 `1500 ms`）自动透传原文。
- [x] **防回程流式假死与中转炸流**：SSE 回程默认仅对白名单 UA 启用 `gzip level 1 + Z_SYNC_FLUSH`；`br`/`zstd` 需经独立客户端白名单实测开启；首块 SSE 零缓冲直吐；支持按 API Key 秒级熔断禁压。
- [x] **零业务内容留存**：观测指标、本地环形诊断缓冲与 SQLite 数据库**严禁记录 Prompt 原文、响应正文或明文 API Key**，仅保留脱敏摘要与字节/耗时元数据。
- [x] **防监控反噬贵线 OUT**：常态仅 60s 本地预聚合后经 Zstd 压缩上报，单请求明细仅异常主动上报或打开诊断页时按需订阅（离页即停推）。

---

## 安全漏洞反馈

如在 VeloGate 中发现安全隐患（如绕过 `X-VG-*` 信任边界、压缩炸弹、跨租户缓存泄露或鉴权问题），请勿在公开 Issue 中披露复现细节，请通过仓库维护者的私密安全通道（如 GitHub Private Vulnerability Reporting）提交，并附带影响范围与最小复现步骤。
