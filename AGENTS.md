# MintDisk 工程开发与协作规范（AGENTS.md）

本文件是 **MintDisk** 仓库的最高优先级工程约束，面向所有人类开发者与 AI 编程助手。修改代码、设计清理规则、新增平台能力或发版前必须严格遵守本文件中的红线与约定；更详尽的蓝图、安全防误删规范与路线图见 `docs/` 目录：

- 系统架构蓝图：[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)
- 核心防误删与安全删除规范：[docs/SAFETY_SPEC.md](docs/SAFETY_SPEC.md)
- 分阶段实施规划与里程碑：[docs/ROADMAP.md](docs/ROADMAP.md)

---

## 1. 不可妥协的架构与安全红线（Non-Negotiable Invariants）

1. **防误删绝对优先（Safety Over Everything）**
   - **宁可漏清，绝不误删**：当任何规则或路径无法 100% 证明可安全删除时，必须跳过并记入日志，绝不靠模糊猜测删除文件。
   - **默认两阶段执行（Preview → Confirm）**：任何删除动作（缓存清理、构建产物清理、安装包清理、磁盘分析删文件、软件卸载残留）必须先执行只读扫描并向用户清晰展示路径与体积，经用户勾选确认后才允许执行删除；CLI 模式下默认或显式提供 `--dry-run` 预演能力。
   - **默认移入回收站 / 废纸篓**：所有用户可见文件、大文件、旧安装包、软件主程序与疑似残留的删除，**默认全部走系统回收站/废纸篓**（macOS `NSFileManager::trashItemAtURL`，Windows `IFileOperation` / `SHFileOperation` + `FOF_ALLOWUNDO`）；永久删除必须为显式二次确认选项。
2. **严禁穿越符号链接 / 挂载点 / Junction 递归删除**
   - 扫描体积与执行删除时**严禁跟随符号链接（Symlink）、Windows 目录联接（Junction / Reparse Point）或外部卷挂载点**，防止顺着“传送门”误删用户真实项目目录、同步盘或外接硬盘数据。
   - 所有待删除路径在落刀前必须统一经过 `mintdisk-safety::PathGuard` 强制校验，命中硬编码受保护根目录（如系统核心区、用户个人文档/桌面/图片根目录本身、`.git`、`.ssh`、钥匙串/凭据目录、用户自定义白名单）直接拒绝。
3. **零无感后台常驻与按需托盘（Zero Hidden Daemon & Optional Lean Tray）**
   - **严禁**未经授权开机自启、后台计划任务、后台定时扫盘、后台常驻联网或托盘广告/弹窗。
   - `MintDisk` 是按需运行的桌面效率工具（双入口：图形窗口 + 命令行 CLI），支持可选的系统托盘状态模式（默认关闭主窗口时最小化到系统托盘，可在「设置」关闭恢复关窗直接 0 MB 退出）：
     - 托盘状态悬浮卡收起时必须**立即终止硬件采样线程（闲置 0% CPU）**，并释放悬浮卡 WebView 内存；
     - 关闭主窗口转入托盘时同步释放主窗口 WebView，仅保留极轻原生托盘宿主；
     - 右键托盘选择「彻底退出 MintDisk」（或关闭托盘驻留后关窗）时进程必须彻底终止，内存与 CPU 严格归零（**0 MB / 0% CPU**）。
4. **严格干净室原创与协议合规（Clean-Room Originality）**
   - 本项目采用 **MITNC-1.1** 许可协议（根 `Cargo.toml` 使用 `license-file = "LICENSE"`，各成员 crate 继承 `license-file.workspace = true`）。
   - **严禁**复制、翻译或照搬任何 GPLv3 清理工具（如 `tw93/Mole`、BleachBit 等）的脚本、清理规则表或品牌素材；所有代码、扫描规则与界面均须 100% 独立原创设计并附自研单元测试。
5. **操作审计日志与滚动诊断日志强制落盘（脱敏）**
   - 所有实际执行的删除/移动至回收站动作必须写入持久化**操作审计日志**（`logs/operations.log`），记录时间戳、动作类型、目标路径、释放体积与结果，便于事后回溯排障。
   - 运行异常与崩溃通过统一滚动日志（`logs/mintdisk.log`，单文件上限 `1 MiB` × 2 份）与 Panic Hook 自动落盘；日志写入前强制过滤潜在敏感路径/凭据片段，界面提供「诊断与日志 → 一键复制 / 导出排障报告」。
6. **最小权限原则（Least Privilege）**
   - 默认以普通用户身份运行，绝不要求启动时全局提权（无强制 `sudo` / UAC 清单）；仅在用户主动勾选需要系统权限的维护或卸载项时，按需触发单次系统提权提示。
   - macOS 下检测到因隐私权限（Full Disk Access）受限而无法读取某目录时，只跳过并清晰提示原因与授权引导，绝不静默吞错或报假 0 字节。
7. **HTTP / TLS 与远程更新按需安全配置**
   - 若集成按需远程更新（`mintdisk-updater`），必须仅在打开应用时按需检查（24 小时冷却，关窗零联网），强制 HTTPS + 系统根证书库（`NativeTls` + `PlatformVerifier`）+ 系统代理 + 安装包 SHA-256 强校验。
8. **Windows 安装器编码与测试零污染**
   - `installer/mintdisk.iss` 必须保留 UTF-8 BOM（`0xEF 0xBB 0xBF`）。
   - 严禁为了迁就测试在正式代码中添加仅供测试使用的构造方法、字段、开关或入口。

---

## 2. 仓库模块边界与依赖方向

```text
apps/mintdisk              ──► 单一二进制双入口（无参数启动原生 WebView 桌面 App，带子命令走极速 CLI）
                               依赖全部核心引擎 + 平台适配 crate，关窗即彻底退出 (0 MB)

crates/mintdisk-core       ──► 跨平台模型 / 配置 / 白名单 / 滚动日志与操作审计 / 公共任务取消令牌（零平台 API、零网络）
crates/mintdisk-safety     ──► PathGuard 强校验 / 符号链接与重解析点拦截 / 受保护根路径黑名单 / 安全删除执行器
crates/mintdisk-analyzer   ──► 高性能多线程并发磁盘空间分析引擎（树状聚合 / Top 大文件 / 增量进度流）
crates/mintdisk-cleaner    ──► 开发者构建产物扫描（Purge）+ 旧安装包发现 + 声明式安全缓存清理规则引擎
crates/mintdisk-uninstaller ──► 应用清单枚举与高置信度残留匹配（阶段二：必须经用户人工勾选确认）
crates/mintdisk-monitor    ──► 跨平台低开销实时系统健康采样（CPU / 内存 / 磁盘 I/O / 网络 / 进程 Top）
crates/mintdisk-platform-win ──► Win32 回收站 / Junction 探测 / 注册表与 MSIX 软件枚举 / 磁盘卷与性能计数
crates/mintdisk-platform-mac ──► macOS 废纸篓 / APFS 占用与可清除空间 / .app 与 LaunchAgents 枚举 / Mach 性能采样
crates/mintdisk-updater    ──► SHA-256 强校验按需远程更新引擎（Windows .exe + macOS .dmg）
```

---

## 3. 核心工程原则与前端避坑要点

- **工程原则**：严格遵循 **KISS / YAGNI / DRY / SOLID**。优先最小可行改动，不为假想需求提前抽象；所有磁盘遍历必须支持实时取消（`AtomicBool` 取消令牌），切换页面或关闭窗口时毫秒级终止扫描线程。
- **前端表单数据流红线（`apps/mintdisk/ui/app.js`）**：
  - `render*()` 只负责视觉渲染，**严禁**在重渲染时覆写用户正在输入或勾选中的 `<input>` 状态；
  - 扫描结果勾选状态由独立选择集合维护，执行清理前必须弹窗或二次确认条清晰汇总“共选中 X 项、预计释放 Y GB、将移入回收站/废纸篓”；
  - 任何错误在对应卡片内常驻显示完整可复制的中文报错信息，绝不吞掉底层系统错误码。
- **配置向后兼容**：`AppConfig` 新增字段必须带 `#[serde(default)]` 并补齐反序列化兼容单测。

---

## 4. 提交与发版前强制验证清单

开始编码进入阶段一后，每次提交前必须全部通过：

```bash
# 1. 前端脚本语法检查（改动 ui/app.js 时必跑）
node --check apps/mintdisk/ui/app.js

# 2. 全量单元测试（锁定依赖，重点覆盖 PathGuard 与防误删红线测试）
cargo test --workspace --locked

# 3. 本机目标与 Windows MSVC 交叉静态检查（零警告）
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --workspace --target x86_64-pc-windows-msvc -- -D warnings

# 4. 改动 installer/mintdisk.iss 时确认 UTF-8 BOM (ef bb bf) 仍存在
head -c 3 installer/mintdisk.iss | xxd
```
