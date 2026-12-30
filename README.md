<p align="center">
  <img src="assets/logo/mintdisk-icon-1024.png" width="88" height="88" alt="MintDisk Logo" />
</p>

# MintDisk

> 极速、安全、零后台常驻的 Rust 跨平台磁盘空间分析与系统清理工具（macOS + Windows）

**MintDisk**（薄荷清盘）是一款用纯 Rust 打造的 Mac + Windows 双端桌面清理与空间分析工具：平时**零后台常驻（关窗即彻底退出，0 MB 占用）**，打开后借由 Rust 多线程并发引擎几秒扫出占用几十 GB 的大文件、开发构建产物、旧安装包与冗余缓存——并坚持 **“先预览勾选、默认进回收站/废纸篓、绝不穿越符号链接、全程可审计”** 的安全底线。

---

## 核心特性

- **真正零后台占用**：无常驻守护进程、无开机偷偷自启、无弹窗打扰；关闭窗口即 0 MB 退出。同时支持图形桌面界面与同名轻量命令行（`mintdisk` CLI）。
- **高速可视化磁盘分析**：多线程并发遍历目录树，快速定位大文件夹与大文件，支持 Treemap 面积图下钻、Top 大文件榜与一键在访达/资源管理器中定位。
- **开发者构建垃圾清理（Purge）**：精准识别并清理 `node_modules`、`target`、`dist`、`build`、`.gradle`、`DerivedData`、`__pycache__` 等可安全重建的构建产物，默认保护近期活跃项目（如 7 天内有改动的仓库默认不勾选）。
- **安全缓存与旧安装包清理**：扫描下载目录积灰的 `.dmg` / `.exe` / `.msi` 安装包与明确安全的应用缓存，强制先预演勾选，支持自定义保护白名单。
- **实时系统健康看板**：打开即看实时 CPU、内存、磁盘空间与 I/O、网络吞吐及高占用进程 Top 榜（纯只读、零常驻）。
- **透明软件卸载与残留清理**：原生提取已装软件图标并扫描高置信度残留与启动项，以透明清单交由用户勾选复核后统一移入废纸篓/回收站。
- **按需安全更新（HTTPS + SHA-256）**：仅在打开应用时按需检查（24 小时冷却，关窗零联网），强制使用系统根证书库与代理配置，下载后通过 SHA-256 强校验再拉起原生安装器。
- **内置诊断与操作审计日志**：每次清理均落盘可追溯的操作日志，同时提供一键复制/导出脱敏排障报告，方便反馈与排查问题。

---

## 本地打包与命令行用法

- **macOS 原生打包（`.app` / `.dmg` / `.zip`）**：运行 `./scripts/package-macos.sh`
- **Windows 安装向导与便携包（`Setup .exe` / `Portable .zip`）**：运行 `pwsh -File scripts/package-windows.ps1`
- **命令行常用入口**：
  - `mintdisk`（无参数直接启动原生桌面界面）
  - `mintdisk analyze [目录]`、`mintdisk purge [目录] --dry-run`、`mintdisk clean --dry-run`
  - `mintdisk uninstall --list`、`mintdisk status`、`mintdisk update --check`

---

## 工程蓝图与设计文档

详细架构与安全红线规范见：

- [AGENTS.md](AGENTS.md) — 最高优先级工程与防误删红线
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — 零常驻双入口架构、并发扫描引擎与双端平台映射
- [docs/SAFETY_SPEC.md](docs/SAFETY_SPEC.md) — 防误删核心安全模型（路径守卫、符号链接拦截、回收站优先、权限边界与审计日志）
- [docs/ROADMAP.md](docs/ROADMAP.md) — 分阶段实施规划、实机验收指标与发版路线

---

## 许可协议

本项目采用 [MITNC-1.1](LICENSE) 许可协议，全部代码与清理规则 100% 独立原创设计。
