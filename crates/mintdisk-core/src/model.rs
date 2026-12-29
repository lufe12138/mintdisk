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
