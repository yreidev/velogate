# 系统架构与技术选型

本文说明 VeloGate 的定位边界、单二进制多角色运行模式、全局数据/控制流、Crate 划分以及经实时校验的最优依赖选型。

---

## 1. 核心架构选择：保留 Nginx + VeloGate 专精旁路

1. **聚焦核心省流，避免重复造轮子**：保留现网 Nginx 负责 `:80/:443`、TLS/HTTP2/HTTP3、证书续期、WAF 与非 AI 站点；VeloGate 专注 AI 路由的双端 50×~200× 瘦身、自愈与精细传输。
2. **A/B 双端口零中断升级**：前置运行 `18080` / `18081` 双槽位，升级时先拉起备用槽、切 Nginx upstream 端口后 `nginx -s reload`，旧连接自然排空，业务零中断。
3. **回程策略全权热控**：AI 路由上 Nginx 设 `gzip off; proxy_buffering off;`，把回程压缩、UA 白名单、API Key 秒级熔断、SSE 微批合包与单/双向计费适配统一收口到 VeloGate，改策略无需 reload Nginx。
4. **源站老业务零侵入**：源站原有 Nginx 与普通线路直连流量完全不动；VeloGate Origin 独立接收贵线 Edge 回源，还原验真后转发至本机业务网关。

---

## 2. 单二进制解耦运行模式

单一二进制 `velogate` 通过子命令区分角色，数据面与控制面内部完全解耦：

| 命令 | 部署位置 | 职责 |
|---|---|---|
| `velogate origin --with-panel` | 不限流普通线主源站（初期最省事） | 源站 AI 还原转发引擎 + 内嵌轻量控制面与 WebUI；后续可随时拆分迁移。 |
| `velogate origin` | 扩展不限流源站 | 纯数据面源站节点，注册入主控并加入一致性哈希源站池。 |
| `velogate panel` | 独立低配主控机（可选） | 仅跑控制面 + SQLite + WebUI，方便源站换机或横向扩容。 |
| `velogate edge` | 贵线路前置机（或可选开发者本机/内网出口） | 轻量数据面引擎（默认作为服务端透明旁路监听 `127.0.0.1:18080`，基础 RSS `< 25 MB` + 严格内存硬边界；亦支持本地发包模式直连远端 Origin 并对普通上游自动降级透传）。 |
| `velogate doctor` / `nginx-snippet` | 运维辅助 | 宿主机内核调优体检与标准 Nginx 配置片段生成。 |

---

## 3. 全景数据流与控制流

```mermaid
flowchart LR
    C1["贵线 AI 客户端"]
    C2["普通不限流线用户"]
    OtherWeb["其它业务 / 官网 / 面板"]

    subgraph EdgeHost["贵线路前置机"]
        EdgeNginx["前置原有 Nginx (TLS / 证书 / WAF / 其它网站)"]
        subgraph EdgeVG["VeloGate Edge (127.0.0.1:18080)"]
            OutPipe["去程管线: 脱敏 -> Blob抠图 -> 多基准Delta / FastCDC"]
            Transport["回源传输: QUIC / H2 origin-link (或 HTTP Keep-Alive)"]
            RetPipe["回程管线: 单/双向适配 -> SSE微批 -> 白名单/Key熔断压缩"]
            LocalObs["零偷流观测: QUIC quinn / TCP_INFO + /proc/net/dev + 本地环形诊断缓冲"]
            OutPipe --> Transport
        end
    end

    subgraph OriginHost["不限流普通线源站机"]
        subgraph OriginVG["VeloGate Origin (:9443 TLS 或本机回环)"]
            Decode["鉴权 -> 解压 -> Blob拼回 -> 全文 SHA-256 验真"]
            OriginResp["按 X-VG-Resp-Pref 吐明文或预压缩流"]
        end
        AiGW["本机业务网关 (127.0.0.1)"]
        Panel["VeloGate Panel (SQLite WAL + 内嵌 WebUI, 可独立拆机)"]
        OrigNginx["源站原有 Nginx (:443 保留普通线直连业务)"]
    end

    C1 -->|"HTTPS :443"| EdgeNginx
    EdgeNginx -->|"非 AI 站点"| OtherWeb
    EdgeNginx -->|"AI 路由 (gzip off, proxy_buffering off)"| OutPipe
    Transport -->|"去程压缩流 (省 95%~99%)"| Decode
    Decode --> AiGW
    AiGW --> OriginResp
    OriginResp -->|"回程流 (单向透传 / 双向压缩)"| RetPipe
    RetPipe --> EdgeNginx
    C2 -->|"HTTPS :443 (原样保留)"| OrigNginx
    OrigNginx --> AiGW
    LocalObs <-->|"WSS 加密控制通道 (60s 预聚合压缩上报 + 按需拉取明细)"| Panel
```

---

## 4. Cargo 工作空间与模块划分

精简为 8 个高内聚 Crate，职责边界清晰：

```text
velogate/
├── Cargo.toml                  # Workspace 根配置
├── crates/
│   ├── vg-proto/               # 协议头 (X-VG-*)、错误码、ConfigSnapshot、控制面消息
│   ├── vg-codec/               # Base64(含\/转义)/Multipart 扫描、CCtx/DCtx 池化 Zstd Delta、SHA-256、匿名溢写
│   ├── vg-cache/               # 严格字节预算 W-TinyLFU (BaseCache / BlobCache / EdgeBlobIndex / 多基准+前缀指纹选择)
│   ├── vg-sse/                 # SSE 帧识别、微批合包器、心跳节流、流式 gzip(默认)/zstd/br
│   ├── vg-edge/                # Edge 旁路代理、去程/回程管线、409自愈、回源 TCP_INFO + /proc/net/dev、本地环形缓冲
│   ├── vg-origin/              # Origin 解码还原验真、多 Host 路由转发、回程按需预压缩
│   ├── vg-panel/               # 解耦控制面 (支持内嵌或独立运行)、SQLite WAL、WSS 注册/按需订阅、rust-embed WebUI
│   └── vg-cli/                 # 单二进制入口 (`edge` | `origin` | `panel` | `doctor` | `nginx-snippet`)
├── web/                        # React 19 + TypeScript + Vite 6 + Tailwind v4 + HeroUI v3 + Recharts（4 大核心页面）
├── docs/                       # 架构、协议、部署与可观测性规范文档
└── deploy/                     # systemd 模板、Nginx 黄金片段、A/B 双端口热切升级脚本
```

---

## 5. 核心依赖选型（实测最优栈）

选型原则：**极致省内存、零隐藏缓冲、原生可控底层 Socket、静态单二进制好部署**。版本号基于 `crates.io` 实时稳定版核验。

### 5.1 Rust 数据面与控制面 Crate

| 领域 | 最终选型（稳定版） | 选型理由与淘汰对比 |
|---|---|---|
| **异步与 HTTP 内核** | `tokio 1.55` + `hyper 1.13` + `hyper-util 0.1` + `http 1.6` + `http-body-util 0.1` + `bytes 1.12` | **淘汰 `reqwest`**（会自动改头/解压并隐藏原始 socket，拿不到 `TCP_INFO`）；**淘汰 `pingora`**（强绑定 BoringSSL 与自有监听框架，与自定义 `409` 重试、内嵌面板、`origin-link` 隧道耦合过重）。`hyper 1.x` 能 100% 掌控原始 FD、零拷贝流式转发与精确 Header 透传。 |
| **TLS 加密栈** | `rustls 0.23` + `tokio-rustls 0.26` + `aws-lc-rs 1.20`（静态 musl 交叉编译可切 `ring 0.17`） | 摆脱系统 OpenSSL 动态库版本依赖；`aws-lc-rs` 提供硬件 AES-NI/AVX2 汇编加速。 |
| **去程 Delta 压缩** | `zstd 0.14` + `zstd-safe 8.5`（内置绑定官方 C `libzstd`） | **唯一完整方案**：直接调用 `CCtx::ref_prefix` / `DCtx::ref_prefix` + `EnableLongDistanceMatching` + 动态 `WindowLog` + `set_pledged_src_size`，且支持复用固定 `CCtx/DCtx` 池避免内存碎片。 |
| **回程流式压缩** | `flate2 1.1`（`zlib-rs 0.6` 后端）+ `brotli 9.1`（独立白名单按需） | `zlib-rs` 为纯 Rust SIMD（AVX2/NEON）加速 zlib 实现，比传统 C zlib 与 `miniz_oxide` 更快且原生支持 `FlushCompress::Sync`（`Z_SYNC_FLUSH`）精确控制 SSE 逐块刷出。 |
| **冷启动/超长分块（M3）** | `fastcdc 5.0` | 高速 Gear-Hash 变长内容分块，用于 M3 超长上下文（破除 4 MB 窗口上限）与新会话首轮公共 `system`/`tools` 混合去重。 |
| **哈希与高速扫描** | `sha2 0.11` + `xxhash-rust 0.8`（`xxh3`）+ `memchr 2.8` | `sha2` 硬件 SHA-NI/ARMv8 加速验真；`xxh3` 高速前缀指纹聚类；`memchr` SIMD 加速扫描 Base64、multipart boundary 与 SSE `\n\n` 边界。 |
| **内存预算缓存** | `moka 0.12` + `lz4_flex 0.14` + `arc-swap 1.9` + `dashmap 6.2` + `parking_lot 0.13` | `moka` 采用 W-TinyLFU（天生抗一次性垃圾扫描污染），原生内置按字节 `weigher` 上限与 `time_to_idle`；`lz4_flex` 压缩 Edge `BaseCache` 骨架使小内存会话容量翻 4×~6×；`arc-swap` 实现热配置与 Key 熔断无锁原子切换。 |
| **全局内存分配器** | `mimalloc 3.7`（备选 `tikv-jemallocator 0.8`） | **小内存前置保命项**：替代默认 `glibc malloc`，积极向 OS 归还大 Body/Zstd 释放页，大幅压低 RSS 碎片并防止 512 MiB 限制下 OOM。 |
| **控制面与持久化** | `axum 0.8` + `tokio-tungstenite 0.30` + `rusqlite 0.44`（`bundled`）+ `rust-embed 8.14` | `rusqlite bundled` 零外部数据库依赖且编译轻快（淘汰重型 `sqlx`）；`rust-embed` 将前端产物直接编译进单二进制。 |
| **序列化、安全与系统** | `serde 1.0` + `serde_json 1.0` + `toml 0.9` + `postcard 1.1` + `ulid 3.0` + `argon2 0.6` + `globset 0.4` + `libc 0.2` + `tempfile 3.27` + `tracing 0.1` + `clap 4.6` | `postcard` 用于 WSS 控制通道与 `origin-link` 极简二进制帧；`argon2` 保护面板密码；`globset` 高效匹配 UA 白名单；`libc` 调 Linux `getsockopt(TCP_INFO)` 与 `O_TMPFILE`。 |
| **复用隧道（M3）** | `h2 0.4` / `quinn 0.11`（QUIC） | M3 `origin-link` 专用复用长隧道，弱网跨洋可选 QUIC 规避队头阻塞。 |

### 5.2 WebUI 前端栈（实测内嵌体积 ~490 KB gzip，`< 500 KB` 目标）

| 领域 | 选型 | 选型理由 |
|---|---|---|
| **框架与构建** | React 19 + TypeScript + Vite 6 + `pnpm 10` | 生态稳定、Tree-shaking 彻底、构建快（CNB 容器 3.8s 全量打包）。 |
| **UI 与样式** | Tailwind CSS v4 + `@heroui/react`（HeroUI v3 开源版）+ `web/src/components/ui/` 自研 Apache-2.0 轻组件 + `lucide-react` | 原生暗/亮双主题 oklch 设计变量、零商业源码依赖、高密度运维布局（`AppLayout`/`Sidebar`/`Navbar`/`KPI`/`TrendChip`/`Segment`/`Timeline`/`EmptyState`）。 |
| **可视化** | Recharts + `web/src/components/ui/charts.tsx` 轻封装（`AreaChart`/`BarChart`/`ChartTooltipContent`） | 支撑“原始去程 vs 应用层压缩后 vs VeloGate L3 出站 / 整机网卡 TX”趋势对比与节点省流对比柱状图，内嵌体积轻快。 |
| **数据流** | `@tanstack/react-query` + 轻量 WebSocket Hook | 聚合看板定时轮询缓存；Live Inspector 进页建连、离页即断，配合零偷流策略。 |
