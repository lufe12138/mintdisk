use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use thiserror::Error;

/// 官方 GitHub Releases 默认更新清单地址（强制 HTTPS）。
pub const DEFAULT_MANIFEST_URL: &str =
    "https://github.com/lufe12138/mintdisk/releases/latest/download/latest.json";

/// 自动按需检查更新的最小冷却时间（24 小时，严格遵循 AGENTS.md 第 7 条）。
pub const UPDATE_COOLDOWN_SECS: i64 = 24 * 60 * 60;

/// 单次安装包下载体积安全上限（256 MiB，防异常大包写爆磁盘）。
pub const MAX_INSTALLER_BYTES: u64 = 256 * 1024 * 1024;

/// 远程 `latest.json` 清单中的单平台安装包元数据。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReleaseTargetAsset {
    pub url: String,
    pub sha256: String,
    #[serde(default)]
    pub size_bytes: u64,
    pub filename: String,
}

/// 远程 `latest.json` 完整发版清单格式（由 GitHub Actions 自动生成）。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReleaseManifest {
    pub version: String,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub release_url: Option<String>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub targets: BTreeMap<String, ReleaseTargetAsset>,
}

/// 检查更新的状态结论。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateStatus {
    /// 发现更高版本且存在当前平台可用的安装包。
    Available,
    /// 当前已是最新版本。
    UpToDate,
    /// 仓库尚未发布任何正式 Release（404 优雅降级，不视作异常故障）。
    NoReleasePublished,
    /// 有新版本但尚未包含当前平台/架构的安装包。
    UnsupportedTarget,
}

/// 返回给桌面界面与 CLI 的结构化更新检查结果。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub status: UpdateStatus,
    pub current_version: String,
    pub latest_version: Option<String>,
    pub published_at: Option<String>,
    pub release_url: Option<String>,
    pub notes: Option<String>,
    pub target_key: String,
    pub asset: Option<ReleaseTargetAsset>,
}

/// 安装包流式下载与校验实时进度。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DownloadProgress {
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
}

/// 已通过 SHA-256 强校验并落盘的安装包信息。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DownloadedInstaller {
    pub path: PathBuf,
    pub sha256: String,
    pub size_bytes: u64,
}

/// 按需更新全链路明确错误类型（所有报错均可读、可复制、不吞底层原因）。
#[derive(Debug, Error)]
pub enum UpdateError {
    #[error("不安全的更新地址（仅允许受信任的 HTTPS 官方发布源）: {0}")]
    InsecureUrl(String),
    #[error("版本号格式无效: {0}")]
    InvalidVersion(String),
    #[error("清单中的 SHA-256 摘要格式无效: {0}")]
    InvalidChecksum(String),
    #[error("安装包文件名不合法，已拒绝写入: {0}")]
    InvalidFilename(String),
    #[error("网络请求失败: {0}")]
    Network(String),
    #[error("解析更新清单失败: {0}")]
    InvalidManifest(String),
    #[error("下载体积超过安全上限（256 MiB），已中止")]
    SizeLimitExceeded,
    #[error("下载已按要求取消")]
    Cancelled,
    #[error("安装包 SHA-256 校验失败（已立即删除损坏文件）: 期望 {expected}，实际 {actual}")]
    ChecksumMismatch { expected: String, actual: String },
    #[error("读写更新文件失败: {0}")]
    Io(#[from] std::io::Error),
    #[error("拉起安装包失败: {0}")]
    LaunchFailed(String),
}

/// 当前运行环境在 `latest.json` 中对应的平台目标键。
pub const fn current_target_key() -> &'static str {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "macos-aarch64"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "macos-x86_64"
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "windows-x86_64"
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        "windows-aarch64"
    }
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "aarch64"),
    )))]
    {
        "unsupported"
    }
}
