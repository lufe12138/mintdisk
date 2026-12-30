use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use thiserror::Error;

/// 清理条目的风险分级（对应 SAFETY_SPEC 第三节）。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevel {
    /// 安全可重建（如超过 7 天未改动的构建产物、明确无副作用缓存）。
    Safe,
    /// 需人工核对（默认不勾选，如 7 天内活跃构建目录、旧安装包、磁盘分析选中的文件）。
    #[default]
    Review,
    /// 高关注项（如应用卸载关联配置、插件、启动项，必须逐项人工复核）。
    Caution,
}

/// 删除执行模式：默认永远走系统回收站/废纸篓。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeleteMode {
    #[default]
    Trash,
    Permanent,
}

impl DeleteMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Trash => "trash",
            Self::Permanent => "permanent",
        }
    }
}

/// 发起扫描或清理的功能模块标识。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanModule {
    Analyzer,
    Purge,
    Installer,
    Cache,
    Uninstall,
    Maintenance,
}

impl CleanModule {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Analyzer => "analyzer",
            Self::Purge => "purge",
            Self::Installer => "installer",
            Self::Cache => "cache",
            Self::Uninstall => "uninstall",
            Self::Maintenance => "maintenance",
        }
    }
}

/// 只读扫描阶段产出的可清理候选项。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CleanCandidate {
    pub path: PathBuf,
    pub size_bytes: u64,
    pub module: CleanModule,
    pub risk: RiskLevel,
    pub reason: String,
    pub default_selected: bool,
}

/// 跨平台物理磁盘占用与文件属性快照（不触发云端占位文件回拉下载）。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct PhysicalSizeInfo {
    pub logical_bytes: u64,
    pub physical_bytes: u64,
    pub is_cloud_placeholder: bool,
    pub is_symlink_or_reparse: bool,
    pub device_id: Option<u64>,
    pub inode: Option<u64>,
    /// 硬链接数量（用于高效去重：仅当 `link_count > 1` 时参与全局 inode 去重集合）。
    pub link_count: u64,
}

/// 本机磁盘卷的只读容量概览信息（用于界面磁盘概览卡片与分析顶栏容量条）。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DiskVolumeInfo {
    pub name: String,
    pub mount_point: PathBuf,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub used_bytes: u64,
    pub is_system: bool,
}

/// 跨平台只读枚举出的已安装应用基础记录（由各平台适配 crate 产出，供 `mintdisk-uninstaller` 组装）。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PlatformAppRecord {
    /// 稳定唯一标识（macOS 为 `bundle_id` 或规范路径，Windows 为注册表视图+键名）。
    pub id: String,
    pub name: String,
    pub version: Option<String>,
    pub publisher: Option<String>,
    /// macOS `CFBundleIdentifier`（Windows 上通常为 `None`）。
    pub bundle_id: Option<String>,
    /// 主程序包（macOS `.app`）或安装目录（Windows `InstallLocation`）。
    pub install_path: Option<PathBuf>,
    /// Windows 官方卸载命令行（macOS 上为 `None`）。
    pub uninstall_command: Option<String>,
    /// 平台报告的估算大小（Windows 注册表 `EstimatedSize`；macOS 由卸载引擎并发实测）。
    pub estimated_bytes: u64,
    /// 最近修改/安装时间（Unix 秒时间戳，可选）。
    pub modified_epoch_secs: Option<i64>,
    /// 是否属于当前用户目录安装（macOS `~/Applications` 或 Windows `HKCU`）。
    pub is_user_scope: bool,
    /// 原生应用图标来源（macOS 为 `.app` 路径，Windows 为注册表 `DisplayIcon` 或可执行文件路径）。
    #[serde(default)]
    pub icon_path: Option<String>,
}

/// 静态/准静态硬件与系统概览信息（只读）。
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct SystemHardwareInfo {
    pub cpu_model: String,
    pub cpu_cores: u32,
    pub os_display: String,
    pub arch: String,
    pub total_memory_bytes: u64,
    pub uptime_secs: u64,
}

/// 平台原始 CPU 累计时间片（用于相邻两次采样做差计算真实占用率）。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RawCpuTicks {
    pub user: u64,
    pub system: u64,
    pub idle: u64,
}

/// 平台原始内存占用快照。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RawMemorySample {
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub swap_used_bytes: u64,
}

/// 平台原始网络累计收发字节数。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RawNetSample {
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub interface_name: String,
}

/// 平台原始单进程资源快照。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RawProcessSample {
    pub pid: u32,
    pub name: String,
    pub memory_bytes: u64,
    /// 进程累计 CPU 耗时（纳秒），供跨采样做差计算 `% CPU`。
    pub cpu_time_ns: u64,
    /// 进程关联的可执行文件或 macOS 所属 `.app` 包路径（供实时进程表懒加载原生应用图标）。
    pub executable_path: Option<PathBuf>,
}

/// 跨平台单次原始系统状态快照（纯只读，无任何后台驻留）。
#[derive(Clone, Debug, Default)]
pub struct RawSystemSample {
    pub hardware: SystemHardwareInfo,
    pub cpu_ticks: RawCpuTicks,
    pub load_avg_1m: Option<f64>,
    pub memory: RawMemorySample,
    pub volumes: Vec<DiskVolumeInfo>,
    pub network: RawNetSample,
    pub processes: Vec<RawProcessSample>,
}

/// 移入系统废纸篓 / 回收站失败的明确错误分类。
/// 严禁任何实现在回收站不可用时静默降级为永久删除。
#[derive(Debug, Error)]
pub enum TrashError {
    #[error("目标路径不存在: {0}")]
    NotFound(String),
    #[error("权限不足，无法移入回收站/废纸篓: {0}")]
    PermissionDenied(String),
    #[error("目标所在磁盘不支持回收站或超出回收站容量限制，已安全中止（未执行永久删除）: {0}")]
    UnsupportedRecycleBin(String),
    #[error("目标正被其他程序占用，已跳过: {0}")]
    Busy(String),
    #[error("移入回收站/废纸篓失败: {0}")]
    Failed(String),
}

/// 平台原生回收站 / 废纸篓抽象接口。
/// 由 `mintdisk-platform-mac` 与 `mintdisk-platform-win` 提供具体实现。
pub trait PlatformTrash: Send + Sync {
    fn move_to_trash(&self, path: &Path) -> Result<(), TrashError>;
}
