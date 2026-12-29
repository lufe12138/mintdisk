use crate::error::SafetyViolation;
use mintdisk_core::config::{
    AppPaths, Whitelist, path_starts_with_component, paths_equal, strip_verbatim_prefix,
};
use std::fs;
use std::path::{Component, Path, PathBuf};

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

/// 跨平台受保护个人标准根目录名称（仅禁止删除这些根目录本身，允许按规则清理其下的具体文件）。
const PERSONAL_ROOT_NAMES: &[&str] = &[
    "Desktop",
    "Documents",
    "Downloads",
    "Pictures",
    "Movies",
    "Videos",
    "Music",
];

/// 跨平台严禁触碰的敏感目录名（本身及其全树均禁止删除）。
const SENSITIVE_COMPONENT_NAMES: &[&str] = &[".git", ".ssh", ".gnupg", ".aws", ".kube"];

/// `PathGuard` 运行所需的环境上下文。
#[derive(Clone, Debug, Default)]
pub struct GuardContext {
    pub home_dir: Option<PathBuf>,
    pub app_data_dir: Option<PathBuf>,
    pub whitelist: Whitelist,
    pub system_drive: Option<PathBuf>,
    pub appdata_dir: Option<PathBuf>,
    pub local_appdata_dir: Option<PathBuf>,
    pub onedrive_dirs: Vec<PathBuf>,
}

impl GuardContext {
    /// 从当前操作系统环境变量与标准目录构建默认安全上下文。
    pub fn from_system(app_paths: Option<&AppPaths>, whitelist: Whitelist) -> Self {
        let home_dir = dirs::home_dir();
        let app_data_dir = app_paths.map(|p| p.data_dir.clone());

        let system_drive = detect_system_drive();

        let appdata_dir = std::env::var_os("APPDATA").map(PathBuf::from);
        let local_appdata_dir = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);

        let mut onedrive_dirs: Vec<PathBuf> = Vec::new();
        for env_key in ["OneDrive", "OneDriveCommercial", "OneDriveConsumer"] {
            if let Some(val) = std::env::var_os(env_key)
                && !val.is_empty()
            {
                let path = PathBuf::from(val);
                if !onedrive_dirs.iter().any(|p| paths_equal(p, &path)) {
                    onedrive_dirs.push(path);
                }
            }
        }
        if let Some(home) = &home_dir {
            let default_od = home.join("OneDrive");
            if !onedrive_dirs.iter().any(|p| paths_equal(p, &default_od)) {
                onedrive_dirs.push(default_od);
            }
        }

        Self {
            home_dir,
            app_data_dir,
            whitelist,
            system_drive,
            appdata_dir,
            local_appdata_dir,
            onedrive_dirs,
        }
    }
}

/// 第 1–3 层强制前置安全闸门。
/// 所有删除、清理与卸载动作在落刀前都必须通过本校验器。
#[derive(Clone, Debug)]
pub struct PathGuard {
    context: GuardContext,
}

impl PathGuard {
    pub fn new(context: GuardContext) -> Self {
        Self { context }
    }

    pub fn whitelist(&self) -> &Whitelist {
        &self.context.whitelist
    }

    /// 校验路径是否满足全部静态安全规则、白名单规则与符号链接/重解析点隔离规则。
    /// 若目标尚不存在，仍会完整校验路径结构、黑名单、白名单与已存在祖先路径。
    pub fn validate_path_rules(&self, target: &Path) -> Result<(), SafetyViolation> {
        // 第 1 层：路径结构合法性
        self.check_structure(target)?;

        // 第 3 层前置：对原始规范路径先做黑名单与白名单校验
        let normalized_target = normalize_alias_path(target);
        self.check_protected_blacklist(&normalized_target)?;
        self.check_whitelist(&normalized_target)?;

        // 第 2 层：逐级校验已存在的祖先目录是否包含符号链接/重解析点
        self.check_ancestors_no_symlink(target)?;

        // 若目标存在，检查目标自身是否为符号链接或重解析点
        match fs::symlink_metadata(target) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err(SafetyViolation::TargetIsSymlinkOrReparsePoint);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(SafetyViolation::MetadataUnavailable(err.to_string()));
            }
        }

        // 若父目录可真实解析，基于真实物理路径二次复核黑名单与白名单，防止别名绕过
        if let Some(resolved) = resolve_via_existing_parent(target) {
            let normalized_resolved = normalize_alias_path(&resolved);
            self.check_protected_blacklist(&normalized_resolved)?;
            self.check_whitelist(&normalized_resolved)?;
        }

        Ok(())
    }

    /// 检查目标与扫描根目录是否位于同一文件系统卷，防止跨外接盘/网络挂载点越界清理。
    pub fn check_same_volume(&self, root: &Path, target: &Path) -> Result<(), SafetyViolation> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let root_meta = fs::symlink_metadata(root)
                .map_err(|e| SafetyViolation::MetadataUnavailable(e.to_string()))?;
            let target_meta = fs::symlink_metadata(target)
                .map_err(|e| SafetyViolation::MetadataUnavailable(e.to_string()))?;
            if root_meta.dev() != target_meta.dev() {
                return Err(SafetyViolation::CrossVolumeBoundary);
            }
            Ok(())
        }
        #[cfg(windows)]
        {
            let root_clean = strip_verbatim_prefix(root);
            let target_clean = strip_verbatim_prefix(target);
            let root_prefix = root_clean
                .components()
                .next()
                .ok_or(SafetyViolation::CrossVolumeBoundary)?;
            let target_prefix = target_clean
                .components()
                .next()
                .ok_or(SafetyViolation::CrossVolumeBoundary)?;
            let same_prefix = root_prefix
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&target_prefix.as_os_str().to_string_lossy());
            if !same_prefix {
                return Err(SafetyViolation::CrossVolumeBoundary);
            }
            Ok(())
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (root, target);
            Ok(())
        }
    }

    fn check_structure(&self, target: &Path) -> Result<(), SafetyViolation> {
        if target.as_os_str().is_empty() {
            return Err(SafetyViolation::NotAbsolute);
        }
        if target.as_os_str().as_encoded_bytes().contains(&0) {
            return Err(SafetyViolation::ContainsNulByte);
        }
        if !target.is_absolute() {
            return Err(SafetyViolation::NotAbsolute);
        }

        let mut normal_count = 0usize;
        for component in target.components() {
            match component {
                Component::ParentDir => return Err(SafetyViolation::ContainsParentTraversal),
                Component::Normal(_) => normal_count += 1,
                Component::Prefix(_) | Component::RootDir | Component::CurDir => {}
            }
        }

        if normal_count == 0 {
            return Err(SafetyViolation::ProtectedRoot);
        }

        Ok(())
    }

    fn check_whitelist(&self, target: &Path) -> Result<(), SafetyViolation> {
        for entry in &self.context.whitelist.entries {
            let normalized_entry = normalize_alias_path(entry);
            if path_starts_with_component(target, &normalized_entry) {
                return Err(SafetyViolation::UserWhitelisted);
            }
        }
        Ok(())
    }

    fn check_protected_blacklist(&self, target: &Path) -> Result<(), SafetyViolation> {
        // 1. 敏感目录组件（.git / .ssh / .gnupg / .aws / .kube），命中目录本身或任意子路径均拒绝
        for component in target.components() {
            if let Component::Normal(name) = component {
                let name_str = name.to_string_lossy();
                let matched = SENSITIVE_COMPONENT_NAMES.iter().any(|&sensitive| {
                    #[cfg(windows)]
                    {
                        name_str.eq_ignore_ascii_case(sensitive)
                    }
                    #[cfg(not(windows))]
                    {
                        name_str == sensitive
                    }
                });
                if matched {
                    return Err(SafetyViolation::ProtectedCredentialOrVcsPath);
                }
            }
        }

        // 2. MintDisk 自身数据目录（整棵子树受保护）
        if let Some(app_dir) = &self.context.app_data_dir {
            let normalized_app = normalize_alias_path(app_dir);
            if path_starts_with_component(target, &normalized_app) {
                return Err(SafetyViolation::ProtectedAppDataDirectory);
            }
        }

        // 3. 用户主目录本身与一级标准个人目录本身
        if let Some(home) = &self.context.home_dir {
            let normalized_home = normalize_alias_path(home);
            if paths_equal(target, &normalized_home) {
                return Err(SafetyViolation::ProtectedHomeDirectory);
            }
            for personal in PERSONAL_ROOT_NAMES {
                if paths_equal(target, &normalized_home.join(personal)) {
                    return Err(SafetyViolation::ProtectedPersonalDirectory);
                }
            }
        }

        // 4. 平台专属硬编码受保护黑名单
        self.check_platform_blacklist(target)
    }

    fn check_platform_blacklist(&self, target: &Path) -> Result<(), SafetyViolation> {
        #[cfg(target_os = "macos")]
        {
            const MAC_FULL_TREE_PROTECTED: &[&str] = &[
                "/System",
                "/usr",
                "/bin",
                "/sbin",
                "/Library/Apple",
                "/private/var/db",
                "/var/db",
                "/private/etc",
                "/etc",
                "/dev",
            ];
            for protected in MAC_FULL_TREE_PROTECTED {
                if path_starts_with_component(target, Path::new(protected)) {
                    return Err(SafetyViolation::ProtectedSystemDirectory(
                        (*protected).to_string(),
                    ));
                }
            }

            const MAC_SELF_ONLY_PROTECTED: &[&str] =
                &["/Applications", "/Users", "/Library", "/Volumes"];
            for protected in MAC_SELF_ONLY_PROTECTED {
                if paths_equal(target, Path::new(protected)) {
                    return Err(SafetyViolation::ProtectedSystemDirectory(
                        (*protected).to_string(),
                    ));
                }
            }

            if let Some(home) = &self.context.home_dir {
                let normalized_home = normalize_alias_path(home);
                for self_rel in ["Applications", "Library"] {
                    let p = normalized_home.join(self_rel);
                    if paths_equal(target, &p) {
                        return Err(SafetyViolation::ProtectedSystemDirectory(
                            format!("~/{self_rel}"),
                        ));
                    }
                }
                const MAC_HOME_FULL_TREE_PROTECTED: &[&str] = &[
                    "Library/Keychains",
                    "Library/Mail",
                    "Library/Messages",
                    "Library/Mobile Documents",
                    "Library/Photos",
                    "Library/Application Support/MobileSync",
                ];
                for rel in MAC_HOME_FULL_TREE_PROTECTED {
                    let p = normalized_home.join(rel);
                    if path_starts_with_component(target, &p) {
                        return Err(SafetyViolation::ProtectedSystemDirectory(format!(
                            "~/{rel}"
                        )));
                    }
                }
            }
        }

        #[cfg(target_os = "windows")]
        {
            if let Some(sys_drive) = &self.context.system_drive {
                const WIN_FULL_TREE_PROTECTED: &[&str] = &[
                    "Windows",
                    "Program Files",
                    "Program Files (x86)",
                    "$Recycle.Bin",
                    "System Volume Information",
                ];
                for rel in WIN_FULL_TREE_PROTECTED {
                    let p = sys_drive.join(rel);
                    if path_starts_with_component(target, &p) {
                        return Err(SafetyViolation::ProtectedSystemDirectory(
                            p.display().to_string(),
                        ));
                    }
                }

                const WIN_SELF_ONLY_PROTECTED: &[&str] = &["ProgramData", "Users"];
                for rel in WIN_SELF_ONLY_PROTECTED {
                    let p = sys_drive.join(rel);
                    if paths_equal(target, &p) {
                        return Err(SafetyViolation::ProtectedSystemDirectory(
                            p.display().to_string(),
                        ));
                    }
                }
            }

            for (label, base_opt) in [
                ("%APPDATA%", self.context.appdata_dir.as_deref()),
                ("%LOCALAPPDATA%", self.context.local_appdata_dir.as_deref()),
            ] {
                if let Some(base) = base_opt {
                    if paths_equal(target, base) {
                        return Err(SafetyViolation::ProtectedSystemDirectory(
                            label.to_string(),
                        ));
                    }
                    for cred_rel in [
                        r"Microsoft\Protect",
                        r"Microsoft\Credentials",
                        r"Microsoft\Vault",
                    ] {
                        let p = base.join(cred_rel);
                        if path_starts_with_component(target, &p) {
                            return Err(SafetyViolation::ProtectedSystemDirectory(format!(
                                "{label}\\{cred_rel}"
                            )));
                        }
                    }
                }
            }

            for od_root in &self.context.onedrive_dirs {
                if paths_equal(target, od_root) {
                    return Err(SafetyViolation::ProtectedSystemDirectory(
                        "OneDrive 同步根目录".to_string(),
                    ));
                }
            }
        }

        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            const UNIX_FULL_TREE_PROTECTED: &[&str] =
                &["/usr", "/bin", "/sbin", "/etc", "/dev", "/proc", "/sys", "/boot"];
            for protected in UNIX_FULL_TREE_PROTECTED {
                if path_starts_with_component(target, Path::new(protected)) {
                    return Err(SafetyViolation::ProtectedSystemDirectory(
                        (*protected).to_string(),
                    ));
                }
            }
        }

        Ok(())
    }

    fn check_ancestors_no_symlink(&self, target: &Path) -> Result<(), SafetyViolation> {
        let Some(parent) = target.parent() else {
            return Ok(());
        };

        let mut prefix = PathBuf::new();
        for component in parent.components() {
            prefix.push(component.as_os_str());
            match component {
                Component::Prefix(_) | Component::RootDir | Component::CurDir => continue,
                Component::ParentDir => return Err(SafetyViolation::ContainsParentTraversal),
                Component::Normal(_) => {}
            }

            if is_allowed_os_root_alias(&prefix) {
                continue;
            }

            match fs::symlink_metadata(&prefix) {
                Ok(meta) => {
                    if is_symlink_or_reparse(&meta) {
                        return Err(SafetyViolation::AncestorIsSymlinkOrReparsePoint {
                            ancestor: prefix,
                        });
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
                Err(err) => {
                    return Err(SafetyViolation::MetadataUnavailable(err.to_string()));
                }
            }
        }

        Ok(())
    }
}

/// 统一判断元数据是否指向符号链接、NTFS Junction、挂载点或云端重解析点。
pub fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_type().is_symlink()
            || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

/// macOS 顶层系统别名 `/var -> /private/var`、`/tmp -> /private/tmp` 是操作系统自带结构。
/// 仅放行这两个一级系统根别名本身，其余任意层级的符号链接一律禁止穿越。
fn is_allowed_os_root_alias(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        paths_equal(path, Path::new("/var")) || paths_equal(path, Path::new("/tmp"))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        false
    }
}

/// 统一跨平台别名路径：
/// - macOS：将 `/var/...` 与 `/tmp/...` 映射到 `/private/var/...` 与 `/private/tmp/...`；
/// - Windows：剥离 `\\?\` 与 `\\?\UNC\` 扩展前缀。
fn normalize_alias_path(path: &Path) -> PathBuf {
    let cleaned = strip_verbatim_prefix(path);
    #[cfg(target_os = "macos")]
    {
        if let Ok(rest) = cleaned.strip_prefix("/var") {
            return Path::new("/private/var").join(rest);
        }
        if let Ok(rest) = cleaned.strip_prefix("/tmp") {
            return Path::new("/private/tmp").join(rest);
        }
    }
    cleaned
}

/// 通过最近已存在的父目录做物理规范化，仅用于黑名单与白名单二次兜底校验。
fn resolve_via_existing_parent(target: &Path) -> Option<PathBuf> {
    let file_name = target.file_name()?;
    let parent = target.parent()?;
    let canonical_parent = fs::canonicalize(parent).ok()?;
    Some(canonical_parent.join(file_name))
}

fn detect_system_drive() -> Option<PathBuf> {
    if let Some(v) = std::env::var_os("SystemDrive") {
        let mut s = v.to_string_lossy().into_owned();
        if !s.ends_with('\\') && !s.ends_with('/') {
            s.push('\\');
        }
        return Some(PathBuf::from(s));
    }
    #[cfg(windows)]
    {
        Some(PathBuf::from(r"C:\"))
    }
    #[cfg(not(windows))]
    {
        None
    }
}
