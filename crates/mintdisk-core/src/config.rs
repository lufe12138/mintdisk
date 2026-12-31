use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Component, Path, PathBuf};
use thiserror::Error;

pub const APP_DIR_NAME: &str = "MintDisk";
pub const CURRENT_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("无法确定系统本地数据目录")]
    MissingDataDir,
    #[error("读取配置文件失败: {0}")]
    ReadFailed(#[source] std::io::Error),
    #[error("解析配置文件失败: {0}")]
    ParseFailed(#[source] serde_json::Error),
    #[error("写入配置文件失败: {0}")]
    WriteFailed(#[source] std::io::Error),
}

/// 界面主题偏好（默认深空极地暗色，可随时切换浅色或跟随系统）。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    System,
    Light,
    #[default]
    Dark,
}

/// MintDisk 运行期标准文件与日志路径布局。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AppPaths {
    pub data_dir: PathBuf,
    pub config_file: PathBuf,
    pub logs_dir: PathBuf,
    pub app_log_file: PathBuf,
    pub operations_log_file: PathBuf,
}

impl AppPaths {
    /// 基于系统标准本地应用数据目录构建布局。
    pub fn from_system() -> Result<Self, ConfigError> {
        let base = dirs::data_local_dir().ok_or(ConfigError::MissingDataDir)?;
        Ok(Self::from_root(base.join(APP_DIR_NAME)))
    }

    /// 基于指定根目录构建布局（用于便携模式或自定义 `--data-dir`）。
    pub fn from_root(data_dir: PathBuf) -> Self {
        let logs_dir = data_dir.join("logs");
        let config_file = data_dir.join("config.json");
        let app_log_file = logs_dir.join("mintdisk.log");
        let operations_log_file = logs_dir.join("operations.log");
        Self {
            data_dir,
            config_file,
            logs_dir,
            app_log_file,
            operations_log_file,
        }
    }

    /// 确保数据目录与日志目录存在。
    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        fs::create_dir_all(&self.data_dir)?;
        fs::create_dir_all(&self.logs_dir)?;
        Ok(())
    }
}

/// 用户自定义受保护白名单：命中的路径及其所有子路径均会被扫描跳过并由 PathGuard 拒绝删除。
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Whitelist {
    pub entries: Vec<PathBuf>,
}

impl Whitelist {
    pub fn new() -> Self {
        Self::default()
    }

    /// 添加受保护路径（自动去重）。
    pub fn add(&mut self, path: PathBuf) -> bool {
        if path.as_os_str().is_empty() {
            return false;
        }
        if self.entries.iter().any(|existing| paths_equal(existing, &path)) {
            return false;
        }
        self.entries.push(path);
        true
    }

    /// 移除指定白名单路径。
    pub fn remove(&mut self, path: &Path) -> bool {
        let before = self.entries.len();
        self.entries.retain(|existing| !paths_equal(existing, path));
        self.entries.len() < before
    }

    /// 判断目标路径是否命中任一白名单条目（精确命中或位于受保护目录之内）。
    pub fn contains(&self, target: &Path) -> bool {
        self.entries
            .iter()
            .any(|protected| path_starts_with_component(target, protected))
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

fn default_schema_version() -> u32 {
    CURRENT_SCHEMA_VERSION
}

fn default_active_project_days() -> u32 {
    7
}

fn default_old_installer_days() -> u32 {
    30
}

fn default_check_updates_on_launch() -> bool {
    true
}

fn default_minimize_to_tray() -> bool {
    true
}

/// 应用持久化配置。所有字段均带 `#[serde(default)]`，保证跨版本向后兼容。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub theme: ThemeMode,
    #[serde(default = "default_active_project_days")]
    pub active_project_days: u32,
    #[serde(default = "default_old_installer_days")]
    pub old_installer_days: u32,
    #[serde(default)]
    pub whitelist: Whitelist,
    #[serde(default = "default_check_updates_on_launch")]
    pub check_updates_on_launch: bool,
    #[serde(default)]
    pub last_update_check_epoch: Option<i64>,
    #[serde(default = "default_minimize_to_tray")]
    pub minimize_to_tray: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            schema_version: default_schema_version(),
            theme: ThemeMode::Dark,
            active_project_days: default_active_project_days(),
            old_installer_days: default_old_installer_days(),
            whitelist: Whitelist::default(),
            check_updates_on_launch: default_check_updates_on_launch(),
            last_update_check_epoch: None,
            minimize_to_tray: default_minimize_to_tray(),
        }
    }
}

impl AppConfig {
    /// 读取配置文件；若文件不存在则返回默认配置。
    pub fn load_or_default(paths: &AppPaths) -> Result<Self, ConfigError> {
        if !paths.config_file.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(&paths.config_file).map_err(ConfigError::ReadFailed)?;
        serde_json::from_str(&raw).map_err(ConfigError::ParseFailed)
    }

    /// 原子化保存配置文件（先写临时文件再替换，避免写入中途断电损坏）。
    pub fn save(&self, paths: &AppPaths) -> Result<(), ConfigError> {
        paths.ensure_dirs().map_err(ConfigError::WriteFailed)?;
        let content = serde_json::to_string_pretty(self).map_err(ConfigError::ParseFailed)?;
        let tmp_path = paths.config_file.with_extension("json.tmp");
        fs::write(&tmp_path, content).map_err(ConfigError::WriteFailed)?;

        #[cfg(windows)]
        if paths.config_file.exists() {
            let _ = fs::remove_file(&paths.config_file);
        }

        fs::rename(&tmp_path, &paths.config_file).map_err(ConfigError::WriteFailed)?;
        Ok(())
    }
}

/// 跨平台路径组件比较：在 Windows 上忽略大小写与 `\\?\` 扩展前缀，按组件边界精确匹配前缀。
pub fn path_starts_with_component(target: &Path, prefix: &Path) -> bool {
    let target_clean = strip_verbatim_prefix(target);
    let prefix_clean = strip_verbatim_prefix(prefix);
    let target_parts = normalized_components(&target_clean);
    let prefix_parts = normalized_components(&prefix_clean);
    if prefix_parts.is_empty() || target_parts.len() < prefix_parts.len() {
        return false;
    }
    target_parts
        .iter()
        .zip(prefix_parts.iter())
        .all(|(a, b)| component_eq(a, b))
}

/// 跨平台路径精确相等比较（忽略尾部斜杠、`.` 冗余段与 Windows `\\?\` 扩展前缀）。
pub fn paths_equal(a: &Path, b: &Path) -> bool {
    let a_clean = strip_verbatim_prefix(a);
    let b_clean = strip_verbatim_prefix(b);
    let a_parts = normalized_components(&a_clean);
    let b_parts = normalized_components(&b_clean);
    a_parts.len() == b_parts.len()
        && a_parts
            .iter()
            .zip(b_parts.iter())
            .all(|(x, y)| component_eq(x, y))
}

/// 在 Windows 上剥离 `fs::canonicalize` 产出的 `\\?\` 与 `\\?\UNC\` 扩展前缀，确保路径比较一致。
pub fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let raw = path.to_string_lossy();
        if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{unc}"));
        }
        if let Some(local) = raw.strip_prefix(r"\\?\") {
            return PathBuf::from(local);
        }
    }
    path.to_path_buf()
}

fn normalized_components(path: &Path) -> Vec<Component<'_>> {
    path.components()
        .filter(|c| !matches!(c, Component::CurDir))
        .collect()
}

fn component_eq(a: &Component<'_>, b: &Component<'_>) -> bool {
    #[cfg(windows)]
    {
        a.as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn config_deserialization_is_backward_compatible_with_empty_and_partial_json() {
        let from_empty: AppConfig = serde_json::from_str("{}").expect("empty json must load");
        assert_eq!(from_empty, AppConfig::default());

        let legacy_json = r#"{"theme":"dark","active_project_days":14,"unknown_future_field":123}"#;
        let parsed: AppConfig = serde_json::from_str(legacy_json).expect("partial json must load");
        assert_eq!(parsed.theme, ThemeMode::Dark);
        assert_eq!(parsed.active_project_days, 14);
        assert_eq!(parsed.old_installer_days, 30);
        assert!(parsed.check_updates_on_launch);
        assert!(parsed.minimize_to_tray);
        assert_eq!(parsed.schema_version, CURRENT_SCHEMA_VERSION);
    }

    #[test]
    fn config_round_trip_save_and_load() {
        let dir = tempdir().expect("create temp dir");
        let paths = AppPaths::from_root(dir.path().join("MintDisk"));

        let mut cfg = AppConfig {
            theme: ThemeMode::Light,
            active_project_days: 10,
            ..AppConfig::default()
        };
        cfg.whitelist.add(PathBuf::from("/Users/demo/keep-me"));
        cfg.save(&paths).expect("save config");

        let reloaded = AppConfig::load_or_default(&paths).expect("reload config");
        assert_eq!(reloaded, cfg);
    }

    #[test]
    fn whitelist_matches_exact_and_subpath_without_false_prefix_match() {
        let mut wl = Whitelist::new();
        assert!(wl.add(PathBuf::from("/workspace/important")));
        assert!(!wl.add(PathBuf::from("/workspace/important")));

        assert!(wl.contains(Path::new("/workspace/important")));
        assert!(wl.contains(Path::new("/workspace/important/nested/file.txt")));
        assert!(!wl.contains(Path::new("/workspace/important-backup/file.txt")));
        assert!(wl.remove(Path::new("/workspace/important")));
        assert!(!wl.contains(Path::new("/workspace/important")));
    }
}
