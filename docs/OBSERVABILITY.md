# 账单级可观测性、数据模型与 WebUI 规划

本文定义 VeloGate 的双层真实账单采集口径、「零偷流」控制通道上报策略、SQLite WAL 数据模型以及 4 大核心 WebUI 视图。

---

## 1. 双层真实账单口径

保留 Nginx 后，VeloGate Edge 通过两层互补数据提供精确的真实计费观测：

### 1.1 外网网卡真实账单（`/proc/net/dev`）
- 每 `10 s` 采集一次指定外网网卡（如 `eth0`/`ens3`）的 `tx_bytes / rx_bytes / tx_packets / rx_packets` 增量，与云商机房计费面板几乎 1:1 吻合；
- 若前置机同机混跑其它非 AI 网络服务，WebUI 将「整机网卡总出站」与「VeloGate 纯 AI 流量（应用层 + 回源 `TCP_INFO`）」同屏叠画，既可暴露包头/纯 ACK/重传占比，也可直观拆分 AI 业务与同机其它服务的账单占比。

### 1.2 回源 `TCP_INFO` 精确包级观测
Edge 直接持有发往 Origin 的外网 TCP socket，在请求起止通过 Linux `getsockopt(IPPROTO_TCP, TCP_INFO)` 采集内核差值：

| 指标 | 计算方式 | 说明 |
|---|---|---|
| `connection_reused` | 请求序号 `> 1` | 确认是否免除了跨国 TCP + TLS 握手出站 |
| `tcp_out_bytes` / `tcp_in_bytes` | `Δ tcpi_bytes_sent` / `Δ tcpi_bytes_received` | TCP 净荷出/入站字节 |
| `segs_out / segs_in` | `Δ tcpi_segs_out` / `Δ tcpi_segs_in` | 出/入站总 TCP 段数 |
| `data_segs_out` | `Δ tcpi_data_segs_out` | 携带数据的出站段数 |
| `pure_ack_est` | `max(0, segs_out - data_segs_out)` | 纯 ACK 估算（大包传输隐性 OUT 成本） |
| `retrans_segs` | `Δ tcpi_total_retrans` | 重传段数（贵线双倍计费预警） |
| `l3_out_est` | `tcp_out_bytes + segs_out * hdr_len` | L3 出站估算（IPv4+TCP+TS=`52 B`，IPv6+TCP+TS=`72 B`） |
| `origin_link_up_bytes` | 实际写入回源流的净荷字节 | 去程应用层实际出站 |

> **多路复用归因原则**：HTTP/1.1 Keep-Alive 串行请求为精确单请求差值；多路复用并发流明确标注 `scope = "conn_shared"`，只呈现连接级 L3 窗口 + 单流应用层字节，严禁伪造单流内核计数。

---

## 2. 控制通道「零偷流」上报机制

Edge 部署在昂贵的 OUT 计费机器上，监控本身严禁偷吃流量或打爆源站 SQLite：
- **常态极简预聚合**：Edge 本地内存按 `30s~60s` 预聚合指标，经 Zstd 压缩后批量上报 Panel（每分钟仅几百字节至几 KB）；
- **本地环形诊断缓冲 + 按需订阅**：Edge 本地内存保留最近 `5,000` 条脱敏请求元数据（绝不存 Prompt 原文与明文 API Key）：
  - 平时**仅主动上报异常事件**（`409` 回退、验真失败、队列超时降级、高重传）；
  - 运维打开 WebUI「实时诊断」页时，Panel 通过 WSS 向选中 Edge 临时发起按需实时订阅，关页面即停止推送。

---

## 3. SQLite WAL 数据模型

Panel 仅持久化低频配置快照、预聚合指标和异常事件，确保单文件轻量稳定且支持一键导出备份：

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
        int nic_tx_bytes
        int nic_rx_bytes
        int origin_l3_out_est_bytes
        int origin_retrans_segs
        int retry_409_count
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

## 4. WebUI 信息架构（聚焦 4 大页面）

前端构建后经 `rust-embed` 内嵌进 `velogate` 二进制（Panel 监听 `127.0.0.1:9090`，建议挂在源站现有 Nginx 域名后，自带登录鉴权）。

| 页面 | 核心内容与关键交互 |
|---|---|
| **1. 省流账单总览（Overview）** | 原始总流量 vs 压缩后应用层 vs 真实外网网卡 OUT（`/proc/net/dev`）对比曲线；去程/回程综合压缩比；按 `out_only`/`bidirectional` 节点分组效率榜；409 自愈率与回源重传率。 |
| **2. 节点管理（Nodes）** | Edge / Origin 在线状态、RTT、计费模式、RSS 内存与缓存水位条（Base LRU / Blob 索引 / Origin Blob 池）、压缩队列状态；**一键新增前置节点**（生成带 Bootstrap Token 的启动命令、`systemd` 模板及可直接粘贴的 `nginx.conf` 黄金片段）；一键排水/全量旁路保底开关。 |
| **3. 实时诊断（Live Inspector）** | 按需向选中 Edge 订阅实时请求流（支持按路径、压缩模式、409、重传、Key 脱敏前缀、UA 筛选）；点击展开双栏抽屉——左侧为**回源连接流量卡**（连接复用、TCP 出/入站、L3 出站估算、出/入站段、数据段、纯 ACK、重传、`origin-link` 上行），右侧为**去程抠图/Delta/回程压缩拆解与 6 段 ms 耗时瀑布**。 |
| **4. 策略与熔断中心（Policies & Kill-Switch）** | ① 全局与单节点策略热编辑（`billing_mode`、去程阈值、`max_window_log`、并发槽位、超时降级）；② 回程 UA 白名单（默认安全 `gzip level 1` 预设 + 独立 `br`/`zstd` 实测白名单 + SSE 微批/心跳开关）；③ **API Key 秒级熔断表**（输入 Key 或前缀，秒级推送全网 Edge 强制禁压或直通）；④ 多源站池与一致性哈希权重；⑤ 配置版本号历史与一键回滚。 |
