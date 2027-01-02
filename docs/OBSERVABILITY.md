# 账单级可观测性、告警通知与 WebUI 规划

本文定义 VeloGate 的双层真实账单采集口径、「零偷流」控制通道上报策略、多渠道告警引擎、SQLite WAL 数据模型以及 5 大核心 WebUI 视图（总览、节点与升级、实时请求日志、加速策略、告警与通知）。

---

## 1. 双层真实账单口径

保留 Nginx 后，VeloGate Edge 通过两层互补数据提供精确的真实计费观测：

### 1.1 外网网卡真实账单（`/proc/net/dev`）与 4 段双向计费拆分
- 每 `10 s` 采集一次指定外网网卡（如 `eth0`/`ens3`）的 `tx_bytes / rx_bytes / tx_packets / rx_packets` 增量，与云商机房计费面板几乎 1:1 吻合；
- **4 段双向计费精确记账（`v0.1.4`）**：除去程入站 `raw_up_bytes`、去程回源 `wire_up_bytes`（及 L3 估算 `origin_l3_out_est_bytes`）、回程回源 `wire_down_bytes`（及压缩前明文 `raw_down_bytes`）外，显式采集第 4 段 **Edge → 客户端实际出站 `client_out_bytes`**，并单独汇总命中 Delta / FastCDC / Blob 去重的 **稳态去程 `steady_raw_up_bytes` / `steady_wire_up_bytes`**，避免首轮冷启动随机大图拉低整体压缩比读数；
- **多服务混跑宿主机清晰拆分**：若前置机同机混跑其它非 AI 服务（如代理节点、控制台面板等），总览页主图默认同屏绘制「原始去程 vs 应用层压缩后 vs VeloGate L3 出站（回源 L3 + 客端 OUT）」防止同机百 MB 噪声压扁坐标轴，同时提供一键「叠加整机 TX」开关并在 KPI 卡片与排行表显式展示 **VeloGate 占整机网卡 TX 百分比**。

### 1.2 回源双传输精确包级观测（TCP `TCP_INFO` + QUIC `quinn::Connection::stats()`）
每条 `LiveTraceSample.conn_card` 携带 `transport: "tcp" | "quic"` 标识，按实际回源传输后端采集真实传输层增量（无占位公式）：

#### A. HTTP/1.1 / HTTP/2（`transport = "tcp"`）
Edge 在请求起止通过 Linux `getsockopt(IPPROTO_TCP, TCP_INFO)` 采集内核差值：

| 指标 | 计算方式 | 说明 |
|---|---|---|
| `connection_reused` | 请求序号 `> 1` 且 `socket_id` 相同 | 确认是否免除了跨国 TCP + TLS 握手出站 |
| `tcp_out_bytes` / `tcp_in_bytes` | `Δ tcpi_bytes_sent` / `Δ tcpi_bytes_received` | TCP 净荷出/入站字节 |
| `segs_out / segs_in` | `Δ tcpi_segs_out` / `Δ tcpi_segs_in` | 出/入站总 TCP 段数 |
| `data_segs_out` | `Δ tcpi_data_segs_out` | 携带数据的出站段数 |
| `pure_ack_est` | `max(0, segs_out - data_segs_out)` | 纯 ACK 估算（大包传输隐性 OUT 成本） |
| `retrans_segs` | `Δ tcpi_total_retrans` | TCP 重传段数（贵线双倍计费预警，`>= 3` 触发 `high_retrans`） |
| `l3_out_est` | `tcp_out_bytes + segs_out * hdr_len` | L3 出站估算（IPv4+TCP+TS=`52 B`，IPv6+TCP+TS=`72 B`） |
| `origin_link_up_bytes` | 实际写入回源流的净荷字节 | 去程应用层实际出站 |

#### B. QUIC `origin-link` 长隧道（`transport = "quic"`，`v0.1.4`）
Edge 在 QUIC 请求发送前与响应流结束时分别采集 `quinn::Connection::stats()` 差值，映射到统一 `TcpConnCard` 结构并在 WebUI 动态渲染为 QUIC 指标标签：

| 字段 | QUIC 真实采集来源（`quinn::ConnectionStats`） | 说明 |
|---|---|---|
| `connection_reused` | 同 `stable_id` 且发送前 `udp_tx.datagrams > 0` | 确认命中常驻 QUIC 隧道复用（0 握手开销） |
| `tcp_out_bytes` / `tcp_in_bytes` | `Δ udp_tx.bytes` / `Δ udp_rx.bytes` | 真实 UDP 加密净荷出/入站字节 |
| `segs_out` / `segs_in` | `Δ udp_tx.datagrams` / `Δ udp_rx.datagrams` | 真实出/入站 UDP 数据报数量 |
| `data_segs_out` / `pure_ack_est` | `Δ frame_tx.stream` / `Δ frame_tx.acks` | 真实发送的 QUIC `STREAM` 帧 / `ACK` 帧数 |
| `retrans_segs` | `Δ path.lost_packets` | 真实 QUIC 丢包重传数（`>= 3` 触发 `high_retrans` 异常事件） |
| `l3_out_est` | `udp_out + dgrams_out * hdr_len` | L3 出站估算（IPv4+UDP=`28 B`，IPv6+UDP=`48 B`） |
| `rtt_us` | `path.rtt` | QUIC 路径平滑 RTT（微秒） |

> **多路复用归因原则**：HTTP/1.1 Keep-Alive 串行请求为精确单请求差值（`scope = "per_request"`）；H2 与 QUIC 多路复用并发流明确标注 `scope = "conn_shared"`，只呈现连接级实测增量窗口 + 单流应用层字节，严禁伪造单流内核计数。
>
> **QUIC 自动降级观测（`v0.3.4`）**：当 `origin_link_quic` 遭遇 UDP `:9444` 丢包/阻断自动切换至同源站 TCP TLS HTTP/2（`:9443`）兜底时，Edge 会递增 Prometheus 计数器 `velogate_edge_quic_fallback_total`，且降级期间的 `LiveTraceSample.conn_card.transport` 自动如实回落为 `"tcp"`；待后台探活确认 UDP 恢复后自动切回 `"quic"`。

---

## 2. 控制通道「零偷流」上报机制

Edge 部署在昂贵的 OUT 计费机器上，监控本身严禁偷吃流量或打爆源站 SQLite：
- **常态极简预聚合**：Edge 本地内存按 `30s~60s` 预聚合指标，经 Zstd 压缩后批量上报 Panel（每分钟仅几百字节至几 KB）；
- **本地环形诊断缓冲 + 按需订阅**：Edge 本地内存保留最近 `5,000` 条脱敏请求元数据（绝不存 Prompt 原文与明文 API Key）：
  - 平时**仅主动上报异常事件**（`409` 回退、验真失败、队列超时降级、高重传）；
  - 运维打开 WebUI「实时诊断」页时，Panel 通过 WSS 向选中 Edge 临时发起按需实时订阅，关页面即停止推送。

---

## 3. SQLite WAL 数据模型

Panel 仅持久化低频配置快照、预聚合指标和异常事件，后台每小时自动执行降采样与留存维护（超过 7 天的 `60s` 细桶原子聚合成 `3600s` 小时桶、清理超过 365 天小时历史与 30 天以上旧异常，配合 `PRAGMA optimize`），确保数年无人值守运行下库体积可控、查询毫秒级：

```mermaid
erDiagram
    NODES ||--o{ METRIC_ROLLUPS : reports_60s
    NODES ||--o{ ANOMALY_EVENTS : reports_on_error
    NODES }o--|| CONFIG_VERSIONS : synced_to
    CONFIG_VERSIONS ||--o{ KEY_OVERRIDES : contains

    NODES {
        text id PK
        text name
        text role "edge | origin"
        text billing_mode "out_only | bidirectional"
        text status "online | bypass | draining | offline"
        int synced_version
        int last_heartbeat_ms
        text runtime_stats_json
    }

    CONFIG_VERSIONS {
        int version PK
        text summary
        text snapshot_json
        text created_by
        int created_at_ms
    }

    KEY_OVERRIDES {
        text key_hash PK
        int config_version FK
        text label
        text force_return_encoding "auto | off"
        text force_delta "auto | off"
        text note
    }

    METRIC_ROLLUPS {
        text node_id PK
        int bucket_ts PK
        int bucket_sec "60 | 3600"
        int req_count
        int raw_up_bytes
        int blob_saved_bytes
        int wire_up_bytes
        int raw_down_bytes
        int wire_down_bytes
        int client_out_bytes
        int steady_raw_up_bytes
        int steady_wire_up_bytes
        int nic_tx_bytes
        int nic_rx_bytes
        int origin_l3_out_est_bytes
        int origin_retrans_segs
        int retry_409_count
        int delta_hits
        int blob_hits
    }

    ANOMALY_EVENTS {
        text req_id PK
        text node_id
        int ts_ms
        text event_type "retry_409 | hash_mismatch | queue_bypass | high_retrans"
        text path
        text key_fp
        text detail_json
    }
```

---

## 4. WebUI 信息架构（聚焦 4 大页面，`v0.1.7` 现网实现）

前端构建后经 `rust-embed` 内嵌进 `velogate` 二进制（Panel 监听 `127.0.0.1:9090`，建议挂在源站现有 Nginx 域名后，自带 Argon2id + 防爆破限流登录鉴权与顶栏常驻系统健康胶囊——跨页展示在线节点数、累计省流、稳态压缩比与 409/重传预警，点击直达实时诊断）。

| 页面 | 核心内容与关键交互 |
|---|---|
| **1. 省流账单总览（Overview）** | 支持 `1h / 24h / 7d / 30d` 时间范围；4 张核心 KPI 卡片均内嵌轻量 SVG Sparkline 微型趋势线；新增按「去程 Delta/FastCDC 省流 / L1 抠图省流 / 回程字典省流 / 实际线上传输」拆分的省流贡献占比分布条；原始总流量 vs 应用层压缩后 vs VeloGate L3 出站（含一键叠加整机网卡 TX）对比曲线；4 段双向计费、稳态压缩比与按节点效率榜。 |
| **2. 节点管理（Nodes）** | 顶部 5 项集群汇总条（在线率、平均回源 RTT、集群总 RSS、LZ4 BaseCache 占用、队列超时降级）、按节点状态筛选及**卡片 / 高密度表格**双视图一键切换；单节点展示 RTT、计费模式、RSS 内存与缓存水位条（Base LRU / EdgeBlobIndex）；**一键新增前置节点**向导（生成带 Bootstrap Token 的配置、命令与 Nginx 黄金片段）；一键排水/全量旁路保底开关。 |
| **3. 实时诊断（Live Inspector）** | 按需向选中 Edge 订阅实时请求流（`/api/live/ws?backfill=50\|200\|500\|2000` 可选回放条数，离页自动停推保持零偷流）；顶部 8 个带实时计数的一键快捷筛选胶囊（`非 200 失败`、`409 自愈`、`慢请求 >3s`、`Delta 命中`、`FastCDC`、`抠图命中`、`回程转码`、`有丢包重传`）、多维排序、列显隐定制、全屏视图与一键导出 **CSV / JSON**；点击任意行展开**三标签侧滑抽屉**：①「概览与 4 段计费」（全部元信息字段带一键「按此筛选」与「复制」）；②「压缩与传输链」（L1→L2→L3→回程决策链 + 动态 QUIC `quinn` / TCP `TCP_INFO` 连接流量卡）；③「性能瀑布」（统一 6 段色块堆叠时间轴）。 |
| **4. 策略与熔断中心（Policies & Kill-Switch）** | ① **秒级 WSS 热推策略**（去程 FastCDC 开关、回程 `gzip`/`br` 档位、SSE 微批延迟/字节/心跳节流、静态字典 `sse-v1`、独立 `br`/`zstd` 实测 UA 白名单）；② **API Key 秒级熔断表**（输入 Key 或脱敏前缀，全网 Edge 强制禁压/透传）；③ 多源站池与配置版本历史一键回滚；④ **管理员密码在线修改**（`POST /api/auth/change-password`）。*(注：`billing_mode`、`max_window_log`、`compress_concurrency`、`base_cache_mb` 等底层进程资源参数由前置 `edge-*.toml` 配置并通过 A/B 双槽热切生效。)* |
