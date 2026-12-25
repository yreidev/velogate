# Changelog

本项目变更记录遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/) 规范。

## [Unreleased]

### Added
- 完成 **VeloGate 技术方案 v3（务实专注省流版）** 定稿并初始化仓库规范文档体系：
  - `README.md`、`ROADMAP.md`、`SECURITY.md`、`CHANGELOG.md`
  - `docs/ARCHITECTURE.md`：单二进制解耦架构、8 个高内聚 Crate 布局与经 `crates.io` 实时校验的 Rust/WebUI 最优依赖栈
  - `docs/PROTOCOL.md`：去程 L0–L3 无损瘦身协议（含 `\/` Base64 转义、`CCtx/DCtx` 池化、chunked 阈值探测、`409` 自愈）、回程单/双向统一矩阵与 M3 `origin-link` 规范
  - `docs/DEPLOYMENT.md`：Nginx 黄金配置片段（防缓存/防 POST 重试/A/B 热切）、Edge 硬件档位预设、`systemd` 硬边界与 Origin 多 Host 路由重写
  - `docs/OBSERVABILITY.md`：双层真实账单口径（`/proc/net/dev` + 回源 `TCP_INFO`）、零偷流按需拉流架构、SQLite WAL 模型与 4 页 WebUI 规划
