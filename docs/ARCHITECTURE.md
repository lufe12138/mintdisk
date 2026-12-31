# MintDisk 系统架构蓝图

> 相关文档：
> - 最高优先级工程与安全红线：[AGENTS.md](../AGENTS.md)
> - 核心防误删与安全删除规范：[docs/SAFETY_SPEC.md](SAFETY_SPEC.md)
> - 分阶段实施路线图：[docs/ROADMAP.md](ROADMAP.md)

**MintDisk** 是用纯 Rust（Edition 2024）打造的跨平台（**macOS Apple Silicon + Windows x86_64**）高速磁盘空间分析、开发构建产物清理、安全缓存清理与系统健康监控工具。核心设计理念是：**“单文件双入口（GUI + CLI）、零后台常驻（关窗 0 MB）、并发高吞吐扫盘、防误删安全底座优先”**。

---

## 一、零无感后台常驻与可选托盘双入口架构

与壁纸或剪贴板同步类工具不同，磁盘分析与系统清理本质上是**按需使用的工具**（绝不偷偷开机自启、绝不后台静默扫盘或常驻联网）。同时为满足随时查看系统状态的刚需，提供**可选的系统托盘状态模式**（默认关闭主窗口时收起到托盘，可在「设置」中关闭恢复关窗即 0 MB 退出）：关闭主窗口和收起托盘悬浮卡时均释放对应 WebView 并立刻停止硬件采样（**闲置 0% CPU**），右键托盘点击「彻底退出」即 0 MB 完全退出。

```mermaid
flowchart TD
    Entry["apps/mintdisk（单一原生二进制，~4–6 MiB）"]
    GUI["无子命令启动 → 原生 WebView 桌面界面 + 可选轻量系统托盘\n(tao + wry + tray-icon；托盘弹窗按需懒建、收起停采 0% CPU，退出即 0 MB)"]
    CLI["带子命令启动 → 极速命令行模式\n(mintdisk analyze / purge / clean / status / history)\n支持 --dry-run 与 --json 管道输出"]
    Engine["共享纯 Rust 核心引擎层"]
    Safety["crates/mintdisk-safety（所有删除必经的强制安全闸门）\nPathGuard + 符号链接/Junction拦截 + 白名单 + 回收站优先 + 操作审计"]

    Entry --> GUI
    Entry --> CLI
    GUI --> Engine
    CLI --> Engine
    Engine --> Safety
```

### 运行时资源目标基线

| 运行场景 | 目标内存占用 | 目标 CPU / I/O 表现 | 说明 |
| :--- | :---: | :---: | :--- |
| **彻底退出（或关闭托盘驻留后关窗）** | **0 MB** | **0%** | 进程完全退出，零后台守护、零开机自启、零计划任务 |
| **托盘闲置（主窗与悬浮卡均关闭）** | **~10 – 18 MiB** | **0%** | 仅留轻量原生 Rust 托盘宿主，无 WebView、无硬件轮询采样 |
| **单击托盘打开实时状态悬浮卡** | **~35 – 55 MiB** | **< 0.5%** | 仅在悬浮卡可见时按 1.5s 采样；点外部收起瞬间立刻停采并释放 |
| **打开界面闲置 / 实时状态看板** | **35 – 65 MiB**（含系统 WebView） | **< 0.5%** | 监控页按 1.5s 增量采样；切出监控页立即停采 |
| **CLI 模式扫描 30 万文件目录** | **25 – 60 MiB** | 并发跑满可用 I/O 线程 | 流式归约目录大小，不保留冗余完整路径拷贝，支持随时 `Ctrl+C` 终止 |
| **删除执行阶段** | 几乎零增量 | 顺序/分批提交系统回收站 | 每条成功/失败均原子追加至 `logs/operations.log` |

---

## 二、Workspace 模块边界与依赖关系

```mermaid
flowchart LR
    Core["crates/mintdisk-core\n模型 / 配置 / 白名单 / 滚动日志 / 操作审计 / 取消令牌"]
    Safety["crates/mintdisk-safety\nPathGuard / 符号链接屏障 / 受保护根黑名单 / 安全删除器"]
    Win["crates/mintdisk-platform-win\nWin32 回收站 / Junction 检测 / 注册表应用 / 性能采样"]
    Mac["crates/mintdisk-platform-mac\nNSFileManager 废纸篓 / APFS 物理块 / .app 枚举 / Mach 采样"]
    Analyzer["crates/mintdisk-analyzer\n并发磁盘树分析 / 硬链去重 / Top 大文件"]
    Cleaner["crates/mintdisk-cleaner\n构建产物扫描 (Purge) / 安装包发现 / 声明式安全缓存规则"]
    Monitor["crates/mintdisk-monitor\n实时 CPU / 内存 / 磁盘 / 网络 / 进程 Top 采样"]
    Uninstaller["crates/mintdisk-uninstaller\n应用卸载与人工复核残留匹配（阶段二）"]
    Updater["crates/mintdisk-updater\nSHA-256 强校验按需远程更新"]
    App["apps/mintdisk\nGUI (tao+wry) + CLI 双入口宿主"]

    Safety --> Core
    Win --> Core
    Mac --> Core
    Analyzer --> Core
    Analyzer --> Safety
    Cleaner --> Core
    Cleaner --> Safety
    Cleaner --> Win
    Cleaner --> Mac
    Uninstaller --> Core
    Uninstaller --> Safety
    Uninstaller --> Win
    Uninstaller --> Mac
    Monitor --> Core
    Monitor --> Win
    Monitor --> Mac
    App --> Core
    App --> Safety
    App --> Analyzer
    App --> Cleaner
    App --> Monitor
    App --> Uninstaller
    App --> Updater
    App --> Win
    App --> Mac
```

| 模块 | 职责说明 | 严格边界 |
| :--- | :--- | :--- |
| `crates/mintdisk-core` | `AppConfig`、`Whitelist`、`ScanCancelToken`、脱敏滚动日志（`logs/mintdisk.log`）与操作审计日志（`logs/operations.log`）、跨平台数据模型 | 零平台 API、零网络、零删除文件能力 |
| `crates/mintdisk-safety` | 全仓库**唯一允许执行文件删除/移入回收站的入口**；内置 `PathGuard`、符号链接/Junction 拦截、受保护目录拒绝表、回收站优先策略与审计落盘 | 严禁其他 crate 绕过本模块直接调用 `fs::remove_*` |
| `crates/mintdisk-analyzer` | 并发目录树扫描引擎：支持按物理磁盘占用统计、硬链接 inode 去重、流式进度推送、即时取消、Top-N 大文件与大目录聚合 | 严格只读，绝不修改或删除任何文件 |
| `crates/mintdisk-cleaner` | 三大清理扫描器：**项目构建产物（Purge）**、**下载/桌面旧安装包（Installer）**、**明确安全应用缓存（Cache）**；仅产出带风险分级与原因说明的 `CleanCandidate` 预览清单 | 扫描阶段严格只读；执行必须委托 `mintdisk-safety` |
| `crates/mintdisk-monitor` | 实时系统健康仪表盘采样器：CPU 总占用、物理内存压力、磁盘卷可用空间与读写吞吐、网络收发速率、资源占用 Top 进程 | 纯只读，零常驻后台；界面切离监控页即停止采样 |
| `crates/mintdisk-uninstaller` | （阶段二）枚举已安装应用并匹配高置信度关联配置/缓存/启动项，生成供用户逐项审核勾选的卸载计划 | 严禁自动静默删除任何未勾选残留 |
| `crates/mintdisk-platform-win` | Windows 专属适配：`IFileOperation`/`SHFileOperation` 移入回收站、`FILE_ATTRIBUTE_REPARSE_POINT` 判断、NTFS 物理占用查询、注册表/MSIX 应用列表、Windows 性能计数 | 零浏览器内核 |
| `crates/mintdisk-platform-mac` | macOS 专属适配：`NSFileManager::trashItemAtURL` 移入废纸篓、`st_blocks * 512` 物理占用、完全磁盘访问（FDA）受限检测、`.app` 与 `LaunchAgents` 枚举、Mach 内存/CPU 采样 | 零 Dock 驻留后台、免侵入式系统修改 |
| `apps/mintdisk` | 双入口主程序：默认拉起 `tao + wry` 原生窗口（内嵌零构建 `index.html/styles.css/app.js`），传入 CLI 子命令则直接以无窗口终端模式运行并退出 | 关窗即退出（0 MB）；禁止创建后台常驻服务 |

---

## 三、核心引擎设计要点

### 1. 高速且准确的并发磁盘分析（`mintdisk-analyzer`）
磁盘分析不仅要快，更要**统计准确、不把同一份空间算两遍、不把虚拟/云端占位文件算成占满硬盘**：
- **物理占用 vs 逻辑大小**：
  - macOS APFS / 稀疏文件 / iCloud 云端占位文件：读取 `st_blocks * 512`（实际落盘物理块占用），避免把 50 GB 的“仅在线 iCloud 占位文件”或稀疏虚拟机镜像误报为本地已占满；
  - Windows NTFS：优先区分本地实体文件与 OneDrive 云端占位文件（`FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS` / `FILE_ATTRIBUTE_OFFLINE`），避免扫描过程意外触发云盘把几十 GB 文件从云端自动下载回本地！
- **硬链接去重（Hardlink Deduplication）**：
  - `pnpm` 全局存储、Homebrew、Time Machine 快照与 Nix 存储包含海量硬链接。扫描器维护轻量的 `(dev_id, inode)` 已计费集合，同一底层文件只计一次空间，避免总占用加起来比整块硬盘还大。
- **不跨文件系统边界（One-File-System）**：
  - 扫描主盘 `/` 时自动跳过外接硬盘 `/Volumes/*`、网络共享挂载点与伪文件系统（`/dev`、`/System/Volumes/Data` 重复视图），防死循环与重复统计。
- **紧凑内存树 + 即时取消**：
  - 采用基于索引的扁平节点表（Arena `Vec<DirNode>`），扫描 50 万个文件仅需几十 MB 内存；用户点击「停止」或切换目录时，通过共享 `AtomicBool` 令牌在几毫秒内全部收拢工作线程。

### 2. 开发者构建产物清理（`mintdisk-cleaner::purge`）
这是程序员最高频、最安全、回血最猛（动辄 20–100 GB）的核心功能：
- **精确特征识别（绝不凭文件夹名字盲删）**：
  - 只有同时满足“目录名 + 父项目标志文件”才判定为可安全重建的构建产物：
    - Rust `target/` → 同级必须存在 `Cargo.toml`
    - Node.js `node_modules/` / `.next/` / `.nuxt/` / `dist/` → 同级必须存在 `package.json`
    - Java / Kotlin `.gradle/` / `build/` / `target/` → 同级必须存在 `build.gradle` / `build.gradle.kts` / `pom.xml`
    - Python `.venv/` / `venv/` / `__pycache__/` / `.pytest_cache/` → 同级存在 `pyproject.toml` / `requirements.txt` 或源码 `.py`
    - Apple Xcode `DerivedData/`（标准路径 `~/Library/Developer/Xcode/DerivedData`）
    - .NET `bin/` / `obj/` → 同级必须存在 `*.csproj` / `*.fsproj`
- **活跃项目时间保护**：
  - 默认检测所在项目根目录下最近一次源码修改时间：若 **7 天内仍有修改**（可配置，如 0/3/7/14/30 天），列表中**默认不勾选**并标记「近期活跃」，避免刚删完重新编译耽误干活。
- **找到构建目录后立即剪枝**：
  - 一旦匹配 `node_modules` 或 `target`，仅统计其占用体积，**不再继续向内匹配嵌套子项目**，避免重复列出和性能浪费。

### 3. 双端平台实现对照表

| 能力维度 | macOS（`mintdisk-platform-mac`） | Windows（`mintdisk-platform-win`） |
| :--- | :--- | :--- |
| **安全删除（移入废纸篓/回收站）** | `NSFileManager::trashItemAtURL`（原生零弹窗、支持访达「放回原处」） | `IFileOperation` / `SHFileOperationW`（`FOF_ALLOWUNDO \| FOF_NOCONFIRMATION \| FOF_SILENT`） |
| **符号链接 / 联接点识别** | `symlink_metadata().file_type().is_symlink()` + `lstat` 校验 | `FILE_ATTRIBUTE_REPARSE_POINT`（一并拦住 Symlink、Junction、OneDrive 挂载点） |
| **云端占位文件防误触下载** | `st_blocks == 0 && st_size > 0` 与 `SF_DATALESS` 标志识别 | `FILE_ATTRIBUTE_OFFLINE` / `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS` |
| **权限受限检测** | 扫描 `~/Library` 遇 `EPERM`/`EACCES` 汇总统计并提示开启「完全磁盘访问权限」 | 遇 `ERROR_ACCESS_DENIED` 清晰标注「需管理员权限」并安全跳过，不崩溃 |
| **实时系统监控** | Mach `host_statistics64`（内存压力与 `phys_footprint` 口径一致）+ `sysctl` + `proc_pidinfo` | `GlobalMemoryStatusEx` + `GetSystemTimes` + PDH/Win32 磁盘/网络/进程采样 |
| **应用枚举（阶段二）** | `/Applications` + `~/Applications` `Info.plist` + `LaunchAgents` | 注册表 `Uninstall` 四视图（HKLM/HKCU × 64/32）+ Appx/MSIX |

### 4. 内置「诊断与操作日志」体系（第一天即内置）
吸取 DozeWall 实战经验，MintDisk 从 v0.1 起即内置双轨持久化日志：
- **运行与崩溃日志（`logs/mintdisk.log` + `.1`，上限 `1 MiB × 2`）**：记录扫描耗时、权限跳过原因、错误详情及 Panic Hook 崩溃堆栈；写入前强制脱敏；
- **操作审计日志（`logs/operations.log` + `.1`，上限 `1 MiB × 2`）**：以结构化单行记录每一次实际清理动作（时间、模式 `trash|permanent`、模块 `purge|cache|analyzer|uninstall`、路径、释放字节数、成功/失败原因）；
- 界面内嵌 **「诊断与日志」** 视图，支持筛选、**一键复制脱敏诊断报告**、**导出排障文本**与**打开日志目录**。

---

## 四、视觉与交互定位（承接 DozeWall 极简原生美学）

- **配色基调**：延续高亮纯白（Light）与沉静深色（Dark）双主题；默认强调色选用清爽克制的 **薄荷翡翠绿（Mint Emerald `#10B981` / `#059669`）**，高风险永久删除按钮保留明确警示红。
- **侧栏导航极简 5 模块**（克制不堆砌）：
  1. **磁盘分析**（树状占比条 + 目录面包屑下钻 + Top 大文件列表 + 定位/移入回收站）
  2. **项目清理（Purge）**（扫描常用代码目录，按体积降序展示，标出活跃天数与一键安全瘦身）
  3. **智能清理**（旧安装包 + 明确安全缓存，强制预演勾选 + 自定义白名单）
  4. **应用卸载**（阶段二启用：应用列表 + 可审核关联残留）
  5. **系统状态 & 诊断日志**（实时健康看板 + 操作审计记录 + 一键复制/导出排障报告 + 通用设置/更新）
