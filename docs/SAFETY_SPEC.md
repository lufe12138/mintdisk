# MintDisk 核心防误删与安全删除规范（SAFETY_SPEC）

对于任何磁盘清理与软件卸载工具而言，**“速度慢”只是体验问题，“误删一份不可恢复的用户资料”则是致命信任事故**。本规范定义 `crates/mintdisk-safety` 必须强制落地的五层纵深防御体系——所有清理、分析删文件与卸载模块**严禁绕过本规范直接操作文件系统**。

---

## 一、五层纵深防御模型

```mermaid
flowchart LR
    C["扫描器产出\nCleanCandidate"] --> G1["第 1 层：路径规范化与空值校验\n禁止相对路径 / `..` / 驱动器根"]
    G1 --> G2["第 2 层：符号链接与重解析点拦截\n严禁跨越 Symlink / Junction / 挂载点"]
    G2 --> G3["第 3 层：受保护路径黑名单 + 用户白名单\n硬编码系统区 & 个人核心区不可触碰"]
    G3 --> G4["第 4 层：两阶段人工确认\n展示精确路径 + 体积 + 删除方式"]
    G4 --> G5["第 5 层：默认移入回收站/废纸篓 + 操作审计落盘\n单条失败隔离，绝不中断批处理"]
```

---

## 二、第 1–3 层：`PathGuard` 强制前置校验细则

任何目标路径 `target: &Path` 进入 `SafeDeleter` 执行前，必须**同步串行通过**以下全部断言，任一项不满足即返回 `SafetyViolation` 拒绝执行：

### 1. 路径结构合法性
- 必须为绝对路径（`target.is_absolute()`）；
- 严禁包含 `Component::ParentDir`（`..`）或 NUL 字符；
- 严禁为文件系统根目录（`/`、`C:\`、`D:\`）或 UNC 共享根目录（`\\server\share`）；
- 严禁等于用户主目录本身（`$HOME`、`%USERPROFILE%`）或主目录的一级标准个人文件夹本身。

### 2. 符号链接、目录联接与挂载点绝对禁行
- **只看目标自身元数据（`fs::symlink_metadata`，绝不跟随）**：
  - 若目标本身是符号链接（macOS/Unix `is_symlink()`）或 Windows 重解析点（`FILE_ATTRIBUTE_REPARSE_POINT`，覆盖 Symlink、NTFS Junction、Mount Point 与 OneDrive 云占位目录）→ **拒绝递归清理**；
  - 逐级检查目标的祖先目录（直到用户家目录或盘符根）：若路径中间经过了指向白名单外/受保护区的符号链接，直接拒绝；
  - 对外接卷与网络挂载点：除非用户在「磁盘分析」中显式选定外接卷扫描，自动缓存清理（`clean`）与构建清理（`purge`）**绝不自动跨越卷边界**。

### 3. 硬编码受保护路径黑名单（不可被配置覆盖）

| 平台 | 绝对禁止删除的根目录与高危区域 |
| :--- | :--- |
| **通用跨平台** | 根目录本身、用户主目录本身；用户个人根目录本身（`Desktop`、`Documents`、`Downloads`、`Pictures`、`Movies`/`Videos`、`Music`）；任何 `.git` 仓库目录、`.ssh` 密钥目录、`.gnupg` 密钥目录、`.aws`/`.kube` 凭据目录；MintDisk 自身数据目录与配置文件 |
| **macOS 专属** | `/System`、`/usr`、`/bin`、`/sbin`、`/Library/Apple`、`/private/var/db`、`/Applications` 目录本身；`~/Library/Keychains`、`~/Library/Mail`、`~/Library/Messages`、`~/Library/Mobile Documents`（iCloud 云盘正文）、`~/Library/Photos`、`~/Library/Application Support/MobileSync`（iPhone 备份） |
| **Windows 专属** | `C:\Windows`、`C:\Program Files`、`C:\Program Files (x86)`、`C:\ProgramData` 目录本身、`C:\Users` 目录本身、`%APPDATA%` / `%LOCALAPPDATA%` 目录本身；Windows 凭据库目录（`Microsoft\Protect`、`Microsoft\Credentials`、`Microsoft\Vault`）；`OneDrive` 同步根目录 |

> 注：禁止删除的是“目录本身及受保护区全树”；位于 `Downloads/` 下某个具体的旧 `.dmg` 安装包（经过安装包规则命中且用户明确勾选）允许移入废纸篓，但绝不允许把 `Downloads/` 文件夹本身删掉。

### 4. 用户白名单（Whitelist）
- 用户可在界面或配置文件中添加任意路径或前缀规则（例如某个正在调试的缓存目录或老项目文件夹）；
- 匹配白名单的路径在**扫描阶段直接标记为“受保护跳过”**，在**执行阶段由 `PathGuard` 再次兜底拦截**（双重校验，防前端误传）。

---

## 三、第 4 层：风险分级与两阶段交互约定

所有可清理条目统一标注三级风险标签，决定默认勾选策略与删除方式：

| 风险级别 | 典型条目 | 默认勾选 | 默认删除方式 |
| :--- | :--- | :---: | :--- |
| **Safe（安全可重建）** | 超过 7 天未改动的项目 `target/`、`node_modules/`、`__pycache__`；明确无副作用的应用缓存目录内容 | 可默认勾选（展示明细） | 移入回收站/废纸篓（构建产物可选“直接清理”并明确提示） |
| **Review（需人工核对）** | 7 天内活跃项目的构建目录；下载目录里超过 30 天的 `.dmg`/`.exe`/`.msi` 旧安装包；磁盘分析中用户选中的大文件 | **默认不勾选** | **强制默认移入回收站/废纸篓** |
| **Caution（高关注 / 阶段二）** | 卸载软件时的关联配置、插件、偏好设置与启动项 | **默认仅勾选主程序，残留项逐条展示由用户复核** | **强制默认移入回收站/废纸篓** |

---

## 四、第 5 层：安全执行器、失败隔离与审计日志

1. **优先原生回收站 / 废纸篓**：
   - macOS：直接调用 `NSFileManager::trashItemAtURL`（原生系统能力，无需 Finder 自动化权限弹窗，用户随时可在废纸篓右键「放回原处」）；
   - Windows：调用 Win32 `IFileOperation`（带 `FOF_ALLOWUNDO | FOF_SILENT | FOF_NOERRORUI`），支持长路径与大文件移入回收站；若因文件位于不支持回收站的网络盘/超大容量限制导致移入失败，**必须如实报错跳过，严禁私自偷偷降级成永久删除！**
2. **文件被占用 / 权限不足的宽容隔离**：
   - 批量清理时某一项因文件正被其他软件占用或权限不足失败，只记录该项失败原因并继续处理下一项，结束后汇总展示“成功 X 项（释放 Y GB），跳过/失败 Z 项（可点击查看原因）”。
3. **不可篡改的操作审计记录（`logs/operations.log`）**：
   - 每次删除尝试无论成功与否，均写入一行结构化日志：
     ```text
     [2026-12-29 10:15:02] [OP] mode=trash module=purge status=ok bytes=1845201920 path=".../project-a/target"
     [2026-12-29 10:15:04] [OP] mode=trash module=cache status=blocked reason="命中用户白名单" path="..."
     ```
   - 界面「诊断与日志」支持查看最近清理历史、一键复制排障报告与打开日志目录。

---

## 五、防误删强制单元测试矩阵（`mintdisk-safety`）

代码合并前，以下安全红线单测必须 100% 存在且常绿：
1. 传入根目录（`/`、`C:\`）、用户家目录、`Desktop`/`Documents`/`Downloads` 本体、`..` 路径穿越 → 全部返回 `Err(SafetyViolation)`；
2. 构造指向受保护目录的**符号链接 / Junction** → `PathGuard` 与 `SafeDeleter` 必须拒绝，受保护目标目录内的哨兵文件完好无损；
3. 构造命中用户白名单的子路径 → 扫描跳过且执行层二次拦截拒绝；
4. 构造含硬链接与稀疏文件的临时目录 → 扫描器不重复累加硬链接体积；
5. 模拟某文件只读/不存在触发单条失败 → 兄弟条目照常完成并准确写入 `operations.log`。
