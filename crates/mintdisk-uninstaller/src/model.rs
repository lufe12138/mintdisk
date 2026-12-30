use mintdisk_core::{PlatformAppRecord, RiskLevel};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// 应用卸载模块中单个已安装应用的摘要条目。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AppEntry {
    pub id: String,
    pub name: String,
    pub version: Option<String>,
    pub publisher: Option<String>,
    pub bundle_id: Option<String>,
    pub install_path: Option<PathBuf>,
    pub uninstall_command: Option<String>,
    pub size_bytes: u64,
    pub modified_epoch_secs: Option<i64>,
    pub is_user_scope: bool,
    /// macOS `.app` 主程序包可直接经 `PathGuard` 移入废纸篓；Windows 优先启动官方卸载程序。
    pub can_trash_main_app: bool,
    pub has_native_uninstaller: bool,
    /// 原生应用图标路径/规范（供桌面端按需懒提取并缓存，不直接暴露给前端 URL 参数）。
    #[serde(default)]
    pub icon_path: Option<String>,
    /// 桌面端内嵌协议暴露的安全图标地址（如 `./app-icon/ic_...`）。
    #[serde(default)]
    pub icon_url: Option<String>,
}

impl AppEntry {
    pub fn from_platform_record(rec: PlatformAppRecord, measured_bytes: u64) -> Self {
        let has_native_uninstaller = rec
            .uninstall_command
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let can_trash_main_app = cfg!(target_os = "macos")
            && rec
                .install_path
                .as_ref()
                .is_some_and(|p| p.extension().and_then(|e| e.to_str()) == Some("app"));

        Self {
            id: rec.id,
            name: rec.name,
            version: rec.version,
            publisher: rec.publisher,
            bundle_id: rec.bundle_id,
            install_path: rec.install_path,
            uninstall_command: rec.uninstall_command,
            size_bytes: if measured_bytes > 0 {
                measured_bytes
            } else {
                rec.estimated_bytes
            },
            modified_epoch_secs: rec.modified_epoch_secs,
            is_user_scope: rec.is_user_scope,
            can_trash_main_app,
            has_native_uninstaller,
            icon_path: rec.icon_path,
            icon_url: None,
        }
    }
}

/// 关联残留文件的分类。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResidualKind {
    Application,
    AppSupport,
    Cache,
    Preferences,
    SavedState,
    Logs,
    LaunchAgent,
    Container,
    AppDataRoaming,
    AppDataLocal,
}

impl ResidualKind {
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Application => "主程序",
            Self::AppSupport => "应用支持数据",
            Self::Cache => "缓存与临时数据",
            Self::Preferences => "偏好设置",
            Self::SavedState => "窗口恢复状态",
            Self::Logs => "应用日志",
            Self::LaunchAgent => "后台启动项",
            Self::Container => "沙盒容器",
            Self::AppDataRoaming => "Roaming 配置数据",
            Self::AppDataLocal => "Local 缓存与数据",
        }
    }
}

/// 残留路径匹配置信度（透明展示给用户决策，宁可漏清、绝不乱猜）。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchConfidence {
    Exact,
    High,
    Medium,
}

/// 单个待核对的卸载目标或关联残留条目。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ResidualItem {
    pub path: PathBuf,
    pub size_bytes: u64,
    pub kind: ResidualKind,
    pub kind_label: String,
    pub confidence: MatchConfidence,
    pub reason: String,
    pub risk: RiskLevel,
    /// 遵循 SAFETY_SPEC：仅 macOS 主程序包可默认勾选，全部关联残留强制默认不勾选由用户复核。
    pub default_selected: bool,
}

/// 扫描残留时命中 `PathGuard` / 白名单被安全跳过的路径。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SkippedResidual {
    pub path: PathBuf,
    pub reason: String,
}

/// 已安装应用列表快照。
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct AppListReport {
    pub apps: Vec<AppEntry>,
    pub total_size_bytes: u64,
    pub duration_ms: u64,
    pub cancelled: bool,
}

/// 单个应用的深度残留核对清单（严格只读，绝不自动删除）。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AppInspectReport {
    pub app: AppEntry,
    pub items: Vec<ResidualItem>,
    pub protected_skipped: Vec<SkippedResidual>,
    pub total_bytes: u64,
    pub residual_bytes: u64,
    pub duration_ms: u64,
    pub cancelled: bool,
}
