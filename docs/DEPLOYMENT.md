# 部署与运维指南

本文提供 VeloGate 与现网 Nginx 配合的黄金配置模板、A/B 零中断热升级方案、双端最小配置文件、低配混跑硬件档位建议与多 Host 源站路由示例。

---

## 1. 前置 Nginx 黄金配合配置

VeloGate 内置 `velogate nginx-snippet` 命令及 WebUI 接入向导，可一键输出以下经过防坑校验的配置片段：

```nginx
upstream velogate_edge {
    # 升级时先拉起 18081 备用槽，切此处端口后执行 `nginx -s reload` 实现 A/B 零中断热升级
    server 127.0.0.1:18080;
    keepalive 128;
}

location ~ ^/(v1|v1beta)(/|$) {
    proxy_pass http://velogate_edge;
    proxy_http_version 1.1;
    proxy_set_header Connection "";
    proxy_set_header Host $host;
    proxy_set_header X-Real-IP $remote_addr;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;

    # 关键 1：显式关闭缓冲、gzip、缓存与错误重试（防面板全局配置缓存响应或重试 POST 造成双倍扣费）
    proxy_buffering off;
    proxy_cache off;
    proxy_next_upstream off;
    gzip off;

    # 关键 2：开启 HTTP/2 时放大上传缓冲，避免默认 64KB 窗口拖慢大包上传；外层仅 HTTP/1.1 同样兼容
    proxy_request_buffering on;
    client_body_buffer_size 8m;
    client_max_body_size 100m;

    # 关键 3：长推理/长流式超时
    proxy_read_timeout 900s;
    proxy_send_timeout 900s;
}
```

### 源站回源接入二选一
1. **独立 TLS 端口模式（推荐）**：Origin 直接监听独立端口（如 `:9443` TLS），与源站原有 `:443` 普通线直连流量彻底隔离。
2. **复用源站现有 Nginx `:443` 模式**：若源站防火墙或面板不便新开端口，Origin 可仅监听本机回环（如 `127.0.0.1:19443`），挂在源站现有 Nginx `:443` 的专属回源域名/路径后，直接复用既有源 IP 白名单、共享密钥头与证书体系（注意在对应 `location` 同样关闭 `gzip`、`proxy_buffering`、`proxy_cache`、`proxy_next_upstream`）。

---

## 2. 最小配置文件示例

### 2.1 Edge 节点（`edge.toml`）

```toml
[node]
name = "edge-node-01"
billing_mode = "out_only"            # out_only | bidirectional
wan_iface = "eth0"                   # 用于读取 /proc/net/dev 真实网卡账单
state_dir = "/var/lib/velogate"      # 本地配置快照缓存与匿名溢写目录

[listen]
addr = "127.0.0.1:18080"             # 挂在 Nginx 后；升级备用槽用 18081；本地发包模式直接指向本机代理端口

[mode]
role = "server_proxy"                # server_proxy (默认，挂前置 Nginx 后) | local_agent (本机/内网出口发包，遇普通上游自动降级透传)

[hub]
url = "wss://origin-hub.example.com:9443/control"
bootstrap_token = "vgk_boot_xxxxx"

[limits]
base_cache_mb = 192                  # 按机器档位调优（见第 3 节）
blob_index_entries = 500000
max_inflight_body_mb = 128
max_window_log = 22                  # 4 MB 逻辑窗口（大机可调 23~24），严防小机 OOM
compress_concurrency = 2             # 1~2 vCPU 混跑机建议 1~2
```

### 2.2 Origin + Panel 主源站（`origin.toml`）

```toml
[node]
name = "origin-01"
data_dir = "/var/lib/velogate-hub"

[origin]
listen_addr = "0.0.0.0:9443"         # 独立 TLS 端口；复用源站 Nginx 443 时改为 127.0.0.1:19443
default_upstream = "http://127.0.0.1:3000"
base_cache_mb = 2048
blob_cache_mb = 4096
max_decompressed_mb = 64

# 可选：单条 Origin 链路按来路 Host 分发至本机多个内部网关，并支持按需重写 Host 头
[[origin.routes]]
match_host = "api-fast.example.com"
upstream = "http://127.0.0.1:18080"
rewrite_host = "api-fast.example.com"

[[origin.routes]]
match_host = "beta-fast.example.com"
upstream = "http://127.0.0.1:18080"
rewrite_host = "beta.example.com"

[panel]
enabled = true                       # 设为 false 作纯 worker 源站；独立部署主控用 `velogate panel`
listen_addr = "127.0.0.1:9090"       # 挂在源站现有 Nginx 后面提供 HTTPS 访问
```

---

## 3. 前置硬件档位推荐与 `systemd` 硬隔离

针对不同规格的前置机器（尤其是同机混跑其它网络服务的低配贵线机），推荐按以下档位配置并配合 `systemd` 硬边界：

| 前置机器规格 | `compress_concurrency` | `base_cache_mb` | `max_window_log` | `systemd` 建议硬边界 |
|---|---:|---:|---:|---|
| `1 vCPU / 1~2 GiB`（混跑其它服务） | `1~2` | `128~192` | `22`（4 MB） | `MemoryMax=512M`、`CPUQuota=60%` |
| `2 vCPU / 2~4 GiB` | `2~3` | `256~512` | `23`（8 MB） | `MemoryMax=1G` |
| `4+ vCPU / 4+ GiB`（专机） | `4` | `512~1024` | `24`（16 MB） | `MemoryMax=2G` |

> **低配前置最佳搭配**：当 Edge 为 `1~2 vCPU` 而 Origin 为多核大内存机器时，采用「**Origin 预压 -> Edge 零解压透传**」路径可将绝大部分回程压缩 CPU 卸载至 Origin，不与前置同机服务争抢 CPU。

---

## 4. A/B 双端口零中断升级流程

1. 保持当前运行中的槽位 A（`velogate-edge@18080.service`）继续服务线上流量；
2. 安装新版本二进制，启动槽位 B（`velogate-edge@18081.service`）并检查 `/healthz` 返回 `200`；
3. 将 Nginx `upstream velogate_edge` 改为 `127.0.0.1:18081`，执行 `nginx -t && nginx -s reload`；
4. 新请求无缝切入槽位 B（首轮自动走普通 Zstd，第二轮自动恢复 Delta 命中），等待槽位 A 活跃长连接排空后停止 `velogate-edge@18080.service`。
