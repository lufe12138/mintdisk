# MintDisk 分阶段开发排期与里程碑（ROADMAP）

本规划坚持 **安全底座先于功能、零风险高频价值先于高危系统修改** 的演进策略。经审定，全项目主干收敛为 **2 期开发（总计约 4–5 周 / 20–24 个工作日）**，确保每期均可独立在 macOS 与 Windows 双端实机验收；非核心远期能力放入独立需求池，不占当前排期。

---

## 阶段零：架构与安全蓝图审定（已完成）

- [x] 建立同级独立仓库 `/Users/lufe/Developer/github/mintdisk`（MITNC-1.1 协议，100% 干净室原创）
- [x] 完成 `AGENTS.md` 工程红线、`docs/ARCHITECTURE.md` 架构蓝图、`docs/SAFETY_SPEC.md` 防误删规范与 `docs/ROADMAP.md` 两期开发排期
- [x] 确认两期主干排期并启动第 1 期开发

---

## 第 1 期（v0.1.0｜预计 10–12 个工作日）：核心可用版

**目标**：先立稳“绝对不误删”的安全与日志地基，再交付零后台常驻、双端（macOS + Windows）开箱即用的磁盘分析、构建垃圾/旧安装包/安全缓存清理、权限引导与桌面/命令行双入口。

### 内部推进节奏

1. **安全底座与双轨日志（第 1–3 天｜`mintdisk-core` + `mintdisk-safety` + 双端回收站适配）**：
   - 初始化 Rust Workspace 骨架并打通 macOS + Windows `x86_64-pc-windows-msvc` 双端零警告静态检查；
   - 完成 `PathGuard`、符号链接/重解析点拦截、受保护根目录黑名单、用户白名单管理与原生回收站/废纸篓删除器（macOS `NSFileManager` + Windows `IFileOperation`）；
   - 从第一天即内置脱敏滚动日志（`logs/mintdisk.log`）、操作审计日志（`logs/operations.log`）与 Panic 崩溃钩子；
   - 补齐全部防误删核心单元测试（路径穿越、符号链接逃逸、白名单拦截、单条失败隔离与审计落盘）。
2. **高速并发磁盘分析与三类清理扫描引擎（第 4–7 天｜`mintdisk-analyzer` + `mintdisk-cleaner`）**：
   - 多线程并发目录树遍历 + APFS/NTFS 物理块统计 + 云端占位文件识别（不触发 iCloud/OneDrive 回拉下载）+ 硬链接 inode 去重 + 毫秒级取消；
   - `Purge`：精准识别 Rust / Node.js / Java / Python / .NET / Xcode 等构建产物，默认保护 7 天内活跃项目；
   - `Installer`：扫描下载与桌面目录旧 `.dmg` / `.pkg` / `.exe` / `.msi` 安装包；
   - `Cache`：首批仅纳入 100% 明确安全可重建的用户级缓存，全部强制先扫描预演再勾选清理。
3. **桌面界面、同名 CLI、权限引导与状态监控（第 8–10 天｜`apps/mintdisk` + `mintdisk-monitor`）**：
   - `tao + wry` 原生窗口（高亮白 / 深色切换 + 薄荷翡翠绿强调色），关窗彻底退出（0 MB）；
   - 内置「诊断与操作日志」页（筛选日志、查看清理历史、一键复制诊断报告、导出排障文件）与白名单管理；
   - **提前纳入 macOS 权限引导**：检测「完全磁盘访问权限（FDA）」受限目录，提供清晰提示与系统设置跳转引导；
   - 同二进制提供 `mintdisk analyze` / `mintdisk purge --dry-run` / `mintdisk clean --dry-run` / `mintdisk status` CLI 入口；
   - **弹性缓冲项**：实时系统健康看板（`mintdisk-monitor`，CPU / 内存 / 磁盘 / 网络 / Top 进程，切出页面即停采）；若前序双端兼容或防误删验证耗时超出预期，优先保障安全与清理质量，将监控看板顺延至第 2 期，绝不压缩安全测试时间。
4. **双端实机验收与防误删压测（第 11–12 天）**：
   - 在 macOS 与 Windows 真机逐项完成安全压测、云盘占位测试与关窗零残留验证。

### 第 1 期验收指标

- 在 macOS 与 Windows 上扫描数十万文件项目/用户目录耗时仅数秒，且可随时秒停；
- 扫描含 iCloud / OneDrive 仅在线文件的目录不会触发云盘下载；
- 构造符号链接 / 目录联接指向个人文档目录进行压力测试，100% 被 `PathGuard` 拦截；
- 每次删除默认进入系统废纸篓/回收站，并在 `logs/operations.log` 与界面中完整可查；
- 关闭窗口后任务管理器 / 活动监视器中零进程残留（0 MB / 0% CPU）。

---

## 第 2 期（v1.0.0｜预计 10–12 个工作日）：完整发版版

**目标**：在安全底座稳定运行后，补齐高实用度的智能应用卸载与安全系统维护，并完成双端安装包、按需在线更新与自动化发版链路，达到可公开发布的交付品质。

### 内部推进节奏

1. **智能应用卸载与残留人工复核（第 1–5 天｜`mintdisk-uninstaller`）**：
   - **macOS**：扫描 `/Applications` 与 `~/Applications`，按 `CFBundleIdentifier` 与应用名精准匹配 `Application Support`、`Caches`、`Preferences`、`Saved Application State`、`Logs`、`LaunchAgents` 中的疑似残留；
   - **Windows**：枚举注册表四视图安装程序与 MSIX 应用，支持拉起官方卸载器后扫描安装目录与 `%APPDATA%`/`%LOCALAPPDATA%` 疑似残留；
   - **强制透明复核**：所有疑似残留项默认列出完整路径、体积与匹配置信度，未勾选绝不删除，勾选后统一移入废纸篓/回收站并写入 `operations.log`。
2. **安全系统维护项（第 6–7 天）**：
   - macOS：刷新 DNS 缓存、重建图标/QuickLook 缓存、显示 APFS 本地快照与可清除空间提示（绝不盲目执行破坏性系统修改）；
   - Windows：刷新 DNS 缓存、清空图标/缩略图缓存、按需单次 UAC 提权清理明确的系统级临时目录。
3. **双端安装包、按需更新与自动发版（第 8–10 天｜`mintdisk-updater` + 打包流水线）**：
   - Windows：Inno Setup 6 安装器（UTF-8 BOM，免管理员安装，自带标准卸载与可选用户数据清理）+ 便携 ZIP；
   - macOS：`MintDisk.app` + `.dmg` + `.zip`（Apple Silicon `arm64`）；
   - CLI PATH 快捷注册（可选添加到终端命令，支持一键移除）；
   - 按需远程更新（打开 App 时最多 24 小时检查一次，关窗零后台联网，强制 HTTPS + 系统根证书 + SHA-256 强校验）；
   - 内置一键干净卸载与 GitHub Actions 双端自动构建发布流水线（输出双端安装包、`latest.json`、`SHA256SUMS.txt`）。
4. **全链路回归测试与正式发版（第 11–12 天）**：
   - 在干净的 macOS 与 Windows 环境中完整跑通安装、日常清理、应用卸载、更新检测与彻底卸载流程。

### 第 2 期验收指标

- 卸载测试应用时，疑似残留全部透明列出，未勾选绝不删除，移入回收站后可完整还原；
- macOS 与 Windows 双端安装器开箱即用，一键干净卸载后无后台服务与残留垃圾；
- 更新检查仅在打开应用时按需触发且通过 SHA-256 校验，关窗零后台联网。

---

## 暂不排期（远期需求池，严格遵循 YAGNI）

等第 1–2 期真实稳定运行后，按实际反馈决定是否立项：

- **重复文件精确查找**（先按体积分组 → 头部 4 KiB 采样 → 全量 SHA-256 校验，绝不误判）；
- **大文件分类透视**（视频 / 压缩包 / 虚拟机镜像 / 安装包专项视角）；
- **Linux 桌面与 CLI 适配**。
