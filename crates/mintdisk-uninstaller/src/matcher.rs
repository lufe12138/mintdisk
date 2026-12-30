use crate::model::{AppEntry, MatchConfidence, ResidualItem, ResidualKind, SkippedResidual};
use mintdisk_core::{RiskLevel, ScanCancelToken};
use mintdisk_safety::PathGuard;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// 严禁单独作为目录匹配依据的通用词与大厂公共目录名，防止误扫整家厂商目录。
const STOPWORDS: &[&str] = &[
    "app",
    "apps",
    "application",
    "applications",
    "mac",
    "macos",
    "win",
    "windows",
    "system",
    "helper",
    "agent",
    "daemon",
    "service",
    "client",
    "server",
    "studio",
    "code",
    "pro",
    "plus",
    "lite",
    "free",
    "beta",
    "dev",
    "preview",
    "launcher",
    "updater",
    "update",
    "installer",
    "setup",
    "manager",
    "tool",
    "tools",
    "utility",
    "utilities",
    "data",
    "cache",
    "caches",
    "log",
    "logs",
    "temp",
    "tmp",
    "config",
    "settings",
    "common",
    "shared",
    "local",
    "roaming",
    "programs",
    "program",
    "default",
    "bin",
    "lib",
    "runtime",
    "sdk",
    "cli",
    "core",
    "desktop",
    "player",
    "viewer",
    "browser",
    "driver",
    "drivers",
    "microsoft",
    "apple",
    "google",
    "adobe",
    "intel",
    "nvidia",
    "amd",
    "realtek",
    "mozilla",
    "oracle",
    "jetbrains",
    "tencent",
    "alibaba",
    "bytedance",
    "baidu",
    "netease",
    "huawei",
    "xiaomi",
    "valve",
    "epic",
    "mintdisk",
];

/// 为匹配残留准备的标准化指纹集合。
#[derive(Clone, Debug)]
pub struct AppSignature {
    pub bundle_id_lower: Option<String>,
    pub exact_names: Vec<String>,
    pub compact_names: Vec<String>,
    pub vendor_names: Vec<String>,
}

impl AppSignature {
    pub fn from_app(app: &AppEntry) -> Self {
        let bundle_id_lower = app
            .bundle_id
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| s.len() >= 5 && s.contains('.'));

        let mut exact_names = Vec::new();
        let mut compact_names = Vec::new();
        let mut vendor_names = Vec::new();

        let cleaned_display = clean_app_display_name(&app.name);
        push_if_safe_name(&cleaned_display, 4, &mut exact_names);
        push_if_safe_name(&app.name, 4, &mut exact_names);

        if let Some(install_path) = &app.install_path
            && let Some(stem) = install_path.file_stem().and_then(|s| s.to_str())
        {
            let cleaned_stem = clean_app_display_name(stem);
            push_if_safe_name(&cleaned_stem, 4, &mut exact_names);
        }

        for name in &exact_names {
            let compact = compact_alnum(name);
            if compact.len() >= 5 && !is_stopword(&compact) && !compact_names.contains(&compact) {
                compact_names.push(compact);
            }
        }

        if let Some(pub_name) = app.publisher.as_deref() {
            let cleaned_pub = clean_vendor_name(pub_name);
            if cleaned_pub.len() >= 3 {
                vendor_names.push(cleaned_pub.to_ascii_lowercase());
            }
        }

        Self {
            bundle_id_lower,
            exact_names,
            compact_names,
            vendor_names,
        }
    }
}

/// 扫描 macOS 风格 `Library` 目录树中的高置信度应用残留（所有路径必须经过 `PathGuard` 校验，且默认全部不勾选）。
pub fn scan_mac_library_residuals<F>(
    library_root: &Path,
    app: &AppEntry,
    guard: &PathGuard,
    cancel: Option<&ScanCancelToken>,
    measure_bytes: &F,
) -> (Vec<ResidualItem>, Vec<SkippedResidual>)
where
    F: Fn(&Path) -> u64,
{
    let sig = AppSignature::from_app(app);
    let mut items = Vec::new();
    let mut skipped = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();

    let buckets: &[(&str, ResidualKind, bool)] = &[
        ("Application Support", ResidualKind::AppSupport, true),
        ("Caches", ResidualKind::Cache, true),
        ("HTTPStorages", ResidualKind::Cache, false),
        ("WebKit", ResidualKind::Cache, false),
        ("Preferences", ResidualKind::Preferences, false),
        ("Saved Application State", ResidualKind::SavedState, false),
        ("Logs", ResidualKind::Logs, true),
        ("LaunchAgents", ResidualKind::LaunchAgent, false),
        ("Containers", ResidualKind::Container, false),
        ("Group Containers", ResidualKind::Container, false),
    ];

    for &(rel_dir, kind, allow_vendor_nested) in buckets {
        if is_cancelled(cancel) {
            break;
        }
        let dir = library_root.join(rel_dir);
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };

        for entry in entries.flatten() {
            if is_cancelled(cancel) {
                break;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let entry_name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();

            if let Some((confidence, reason)) = match_mac_entry(&entry_name, kind, &sig) {
                push_residual_checked(
                    path,
                    kind,
                    confidence,
                    reason,
                    guard,
                    measure_bytes,
                    &mut seen,
                    &mut items,
                    &mut skipped,
                );
            } else if allow_vendor_nested
                && ft.is_dir()
                && is_vendor_container_match(&entry_name, &sig)
            {
                // 只下钻一层厂商目录（例如 ~/Library/Caches/Google/Chrome），绝不直接选中 Google 整目录
                scan_nested_vendor_dir(
                    &path,
                    kind,
                    &sig,
                    guard,
                    cancel,
                    measure_bytes,
                    &mut seen,
                    &mut items,
                    &mut skipped,
                );
            }
        }
    }

    (items, skipped)
}

/// 扫描 Windows 风格 `AppData\Roaming`、`AppData\Local` 及 `Local\Programs` 中的应用残留（全部默认不勾选）。
pub fn scan_win_appdata_residuals<F>(
    roaming_dir: Option<&Path>,
    local_dir: Option<&Path>,
    app: &AppEntry,
    guard: &PathGuard,
    cancel: Option<&ScanCancelToken>,
    measure_bytes: &F,
) -> (Vec<ResidualItem>, Vec<SkippedResidual>)
where
    F: Fn(&Path) -> u64,
{
    let sig = AppSignature::from_app(app);
    let mut items = Vec::new();
    let mut skipped = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();

    let scan_roots: Vec<(&Path, ResidualKind)> = [
        roaming_dir.map(|p| (p, ResidualKind::AppDataRoaming)),
        local_dir.map(|p| (p, ResidualKind::AppDataLocal)),
    ]
    .into_iter()
    .flatten()
    .collect();

    for (root, kind) in scan_roots {
        if is_cancelled(cancel) {
            break;
        }
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            if is_cancelled(cancel) {
                break;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() || !ft.is_dir() {
                continue;
            }
            let entry_name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();

            if let Some((confidence, reason)) = match_win_dir_name(&entry_name, &sig) {
                push_residual_checked(
                    path,
                    kind,
                    confidence,
                    reason,
                    guard,
                    measure_bytes,
                    &mut seen,
                    &mut items,
                    &mut skipped,
                );
            } else if is_vendor_container_match(&entry_name, &sig) {
                scan_nested_vendor_dir(
                    &path,
                    kind,
                    &sig,
                    guard,
                    cancel,
                    measure_bytes,
                    &mut seen,
                    &mut items,
                    &mut skipped,
                );
            }
        }
    }

    // 额外扫描 `%LOCALAPPDATA%\Programs` 下按应用名命名的用户级残留目录
    if let Some(local) = local_dir
        && !is_cancelled(cancel)
    {
        let programs_dir = local.join("Programs");
        if let Ok(entries) = fs::read_dir(&programs_dir) {
            for entry in entries.flatten() {
                if is_cancelled(cancel) {
                    break;
                }
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if ft.is_symlink() || !ft.is_dir() {
                    continue;
                }
                let entry_name = entry.file_name().to_string_lossy().into_owned();
                if let Some((confidence, reason)) = match_win_dir_name(&entry_name, &sig) {
                    push_residual_checked(
                        entry.path(),
                        ResidualKind::AppDataLocal,
                        confidence,
                        format!("用户级程序目录 · {reason}"),
                        guard,
                        measure_bytes,
                        &mut seen,
                        &mut items,
                        &mut skipped,
                    );
                }
            }
        }
    }

    (items, skipped)
}

#[allow(clippy::too_many_arguments)]
fn scan_nested_vendor_dir<F>(
    vendor_dir: &Path,
    kind: ResidualKind,
    sig: &AppSignature,
    guard: &PathGuard,
    cancel: Option<&ScanCancelToken>,
    measure_bytes: &F,
    seen: &mut HashSet<PathBuf>,
    items: &mut Vec<ResidualItem>,
    skipped: &mut Vec<SkippedResidual>,
) where
    F: Fn(&Path) -> u64,
{
    let Ok(entries) = fs::read_dir(vendor_dir) else {
        return;
    };
    let vendor_label = vendor_dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();

    for entry in entries.flatten() {
        if is_cancelled(cancel) {
            break;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let child_name = entry.file_name().to_string_lossy().into_owned();
        let child_lower = child_name.to_ascii_lowercase();
        let stripped = strip_vendor_prefix_from_app(&vendor_label, sig);

        let matched = sig.exact_names.iter().any(|n| n == &child_lower)
            || stripped.iter().any(|s| s == &child_lower);
        if matched {
            push_residual_checked(
                entry.path(),
                kind,
                MatchConfidence::High,
                format!("匹配厂商子目录 {vendor_label}/{child_name}"),
                guard,
                measure_bytes,
                seen,
                items,
                skipped,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn push_residual_checked<F>(
    path: PathBuf,
    kind: ResidualKind,
    confidence: MatchConfidence,
    reason: String,
    guard: &PathGuard,
    measure_bytes: &F,
    seen: &mut HashSet<PathBuf>,
    items: &mut Vec<ResidualItem>,
    skipped: &mut Vec<SkippedResidual>,
) where
    F: Fn(&Path) -> u64,
{
    if !seen.insert(path.clone()) {
        return;
    }
    if let Err(violation) = guard.validate_path_rules(&path) {
        skipped.push(SkippedResidual {
            path,
            reason: violation.to_string(),
        });
        return;
    }

    let size_bytes = measure_bytes(&path);
    items.push(ResidualItem {
        path,
        size_bytes,
        kind,
        kind_label: kind.label_zh().to_string(),
        confidence,
        reason,
        risk: RiskLevel::Caution,
        default_selected: false,
    });
}

fn match_mac_entry(
    entry_name: &str,
    kind: ResidualKind,
    sig: &AppSignature,
) -> Option<(MatchConfidence, String)> {
    let lower = entry_name.to_ascii_lowercase();

    // 1. 沙盒容器 / Group Containers：严禁模糊名匹配，只认精确 Bundle ID
    if kind == ResidualKind::Container {
        let bid = sig.bundle_id_lower.as_deref()?;
        if lower == bid {
            return Some((
                MatchConfidence::Exact,
                format!("精确匹配应用标识 {bid}"),
            ));
        }
        // Group Containers 常见格式 `<10位TeamID>.<bundle_id>`
        if let Some((prefix, rest)) = lower.split_once('.')
            && prefix.len() == 10
            && prefix.chars().all(|c| c.is_ascii_alphanumeric())
            && rest == bid
        {
            return Some((
                MatchConfidence::Exact,
                format!("精确匹配沙盒共享容器 {bid}"),
            ));
        }
        return None;
    }

    // 2. 启动项 / 偏好设置 / 窗口状态：优先精确 Bundle ID 与前缀匹配
    if let Some(bid) = sig.bundle_id_lower.as_deref() {
        let stem = strip_known_mac_suffix(&lower);
        if stem == bid {
            return Some((
                MatchConfidence::Exact,
                format!("精确匹配应用标识 {bid}"),
            ));
        }
        if stem.starts_with(bid)
            && stem
                .as_bytes()
                .get(bid.len())
                .is_some_and(|&b| b == b'.' || b == b'-')
        {
            return Some((
                MatchConfidence::High,
                format!("匹配关联子标识 {bid}.*"),
            ));
        }
    }

    // LaunchAgents / SavedState 不按裸应用名猜，只信任 Bundle ID，彻底防止误删同名系统代理
    if matches!(kind, ResidualKind::LaunchAgent | ResidualKind::SavedState) {
        return None;
    }

    // 3. 精确应用名称匹配（长度 >= 4 且不在通用/厂商停用词内）
    let stem = strip_known_mac_suffix(&lower);
    if sig.exact_names.iter().any(|n| n == stem) {
        return Some((
            MatchConfidence::High,
            "精确匹配应用目录名".to_string(),
        ));
    }

    // 4. 紧凑无空格名称匹配（长度 >= 5）
    let compact = compact_alnum(stem);
    if compact.len() >= 5 && !is_stopword(&compact) && sig.compact_names.iter().any(|c| c == &compact) {
        return Some((
            MatchConfidence::Medium,
            "匹配应用名称紧凑形式（请核对路径）".to_string(),
        ));
    }

    None
}

fn match_win_dir_name(
    entry_name: &str,
    sig: &AppSignature,
) -> Option<(MatchConfidence, String)> {
    let lower = entry_name.trim().to_ascii_lowercase();
    if lower.len() < 4 || is_stopword(&lower) {
        return None;
    }
    if sig.exact_names.iter().any(|n| n == &lower) {
        return Some((MatchConfidence::High, "精确匹配应用数据目录".to_string()));
    }
    let compact = compact_alnum(&lower);
    if compact.len() >= 5
        && !is_stopword(&compact)
        && sig.compact_names.iter().any(|c| c == &compact)
    {
        return Some((
            MatchConfidence::Medium,
            "匹配应用紧凑名称（请核对路径）".to_string(),
        ));
    }
    None
}

fn is_vendor_container_match(dir_name: &str, sig: &AppSignature) -> bool {
    let lower = dir_name.trim().to_ascii_lowercase();
    if lower.len() < 3 {
        return false;
    }
    if sig.vendor_names.iter().any(|v| v == &lower) {
        return true;
    }
    // 也检查应用名首词（例如 "Google Chrome" -> "google"）作为厂商容器名
    sig.exact_names.iter().any(|name| {
        name.split_whitespace()
            .next()
            .is_some_and(|first| first.len() >= 4 && first == lower)
    })
}

fn strip_vendor_prefix_from_app(vendor: &str, sig: &AppSignature) -> Vec<String> {
    let v_low = vendor.trim().to_ascii_lowercase();
    let mut out = Vec::new();
    for name in &sig.exact_names {
        if let Some(rest) = name.strip_prefix(&v_low) {
            let trimmed = rest.trim_start_matches([' ', '-', '_']).trim();
            if trimmed.len() >= 4 && !is_stopword(trimmed) {
                out.push(trimmed.to_string());
            }
        }
    }
    out
}

fn strip_known_mac_suffix(lower: &str) -> &str {
    for suffix in [".plist", ".savedstate", ".binarycookies", ".log", ".cache"] {
        if let Some(stripped) = lower.strip_suffix(suffix) {
            return stripped;
        }
    }
    lower
}

/// 剥离 Windows/macOS 展示名尾部常见版本号或架构后缀（如 `App 2.3.1 (x64)` -> `App`）。
fn clean_app_display_name(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    for tag in ["(64-bit)", "(32-bit)", "(x64)", "(x86)", "(arm64)", "(User)", "(Machine)"] {
        if s.to_ascii_lowercase().ends_with(&tag.to_ascii_lowercase()) {
            let new_len = s.len().saturating_sub(tag.len());
            s.truncate(new_len);
            s = s.trim().to_string();
        }
    }
    // 去掉末尾纯版本号段（如 ` 1.24.0` 或 ` v3.2`）
    while let Some((head, tail)) = s.rsplit_once(' ') {
        let t = tail.strip_prefix('v').or_else(|| tail.strip_prefix('V')).unwrap_or(tail);
        if !t.is_empty() && t.chars().all(|c| c.is_ascii_digit() || c == '.') && t.contains('.') {
            s = head.trim().to_string();
        } else {
            break;
        }
    }
    s
}

fn clean_vendor_name(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    for suffix in [
        " Inc.",
        " Inc",
        " LLC",
        " Ltd.",
        " Ltd",
        " Corp.",
        " Corp",
        " Corporation",
        " Co., Ltd.",
        " Co.,Ltd.",
        " Technologies",
    ] {
        if s.to_ascii_lowercase().ends_with(&suffix.to_ascii_lowercase()) {
            let new_len = s.len().saturating_sub(suffix.len());
            s.truncate(new_len);
            s = s.trim().trim_end_matches(',').trim().to_string();
        }
    }
    s
}

fn push_if_safe_name(raw: &str, min_len: usize, out: &mut Vec<String>) {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.len() < min_len || is_stopword(&lower) {
        return;
    }
    if !out.contains(&lower) {
        out.push(lower);
    }
}

fn compact_alnum(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn is_stopword(lower: &str) -> bool {
    STOPWORDS.contains(&lower)
}

fn is_cancelled(cancel: Option<&ScanCancelToken>) -> bool {
    cancel.is_some_and(ScanCancelToken::is_cancelled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mintdisk_core::Whitelist;
    use mintdisk_safety::GuardContext;
    use tempfile::tempdir;

    fn make_guard(base: &Path, wl: Whitelist) -> PathGuard {
        PathGuard::new(GuardContext {
            home_dir: Some(base.join("home")),
            app_data_dir: Some(base.join("mintdisk_data")),
            whitelist: wl,
            system_drive: None,
            appdata_dir: Some(base.join("home").join("AppData").join("Roaming")),
            local_appdata_dir: Some(base.join("home").join("AppData").join("Local")),
            onedrive_dirs: Vec::new(),
        })
    }

    #[test]
    fn mac_matcher_finds_exact_residuals_without_touching_vendor_root_or_protected_paths() {
        let tmp = tempdir().expect("tempdir");
        let lib = tmp.path().join("home").join("Library");
        let google_chrome_cache = lib.join("Caches").join("Google").join("Chrome");
        let google_drive_cache = lib.join("Caches").join("Google").join("DriveFS");
        let exact_pref = lib.join("Preferences").join("com.google.Chrome.plist");
        let exact_saved = lib
            .join("Saved Application State")
            .join("com.google.Chrome.savedState");
        let keychains = lib.join("Keychains").join("com.google.Chrome");
        let whitelisted_support = lib.join("Application Support").join("Google Chrome");

        for d in [
            &google_chrome_cache,
            &google_drive_cache,
            &exact_saved,
            &keychains,
            &whitelisted_support,
        ] {
            fs::create_dir_all(d).expect("mkdir");
        }
        fs::create_dir_all(exact_pref.parent().unwrap()).expect("prefs dir");
        fs::write(&exact_pref, b"plist").expect("write pref");
        fs::write(google_chrome_cache.join("a.bin"), vec![1u8; 4096]).expect("write cache");
        fs::write(google_drive_cache.join("b.bin"), vec![2u8; 4096]).expect("write drive");

        let mut wl = Whitelist::new();
        wl.add(whitelisted_support.clone());
        let guard = make_guard(tmp.path(), wl);

        let app = AppEntry {
            id: "com.google.Chrome".to_string(),
            name: "Google Chrome".to_string(),
            version: Some("132.0".to_string()),
            publisher: Some("Google".to_string()),
            bundle_id: Some("com.google.Chrome".to_string()),
            install_path: Some(PathBuf::from("/Applications/Google Chrome.app")),
            uninstall_command: None,
            size_bytes: 0,
            modified_epoch_secs: None,
            is_user_scope: false,
            can_trash_main_app: true,
            has_native_uninstaller: false,
            icon_path: None,
            icon_url: None,
        };

        let (items, skipped) =
            scan_mac_library_residuals(&lib, &app, &guard, None, &|_| 4096);

        // 绝不可匹配 Google 整个厂商缓存目录或 Google Drive，且全部残留强制 default_selected == false
        assert!(items.iter().all(|it| !it.default_selected && it.risk == RiskLevel::Caution));
        assert!(items.iter().any(|it| it.path == google_chrome_cache));
        assert!(items.iter().any(|it| it.path == exact_pref && it.confidence == MatchConfidence::Exact));
        assert!(items.iter().any(|it| it.path == exact_saved));
        assert!(!items.iter().any(|it| it.path == google_drive_cache));
        assert!(!items.iter().any(|it| it.path == lib.join("Caches").join("Google")));
        assert!(!items.iter().any(|it| it.path == keychains));
        assert!(skipped.iter().any(|s| s.path == whitelisted_support));
    }

    #[test]
    fn win_matcher_isolates_vendor_subfolder_and_never_matches_stopwords() {
        let tmp = tempdir().expect("tempdir");
        let roaming = tmp.path().join("home").join("AppData").join("Roaming");
        let local = tmp.path().join("home").join("AppData").join("Local");

        let app_roaming = roaming.join("Notion");
        let vendor_other = local.join("Microsoft").join("Edge");
        let vendor_target = local.join("JetBrains").join("RustRover");
        let vendor_sibling = local.join("JetBrains").join("PyCharm");

        for d in [&app_roaming, &vendor_other, &vendor_target, &vendor_sibling] {
            fs::create_dir_all(d).expect("mkdir");
        }

        let guard = make_guard(tmp.path(), Whitelist::new());
        let app = AppEntry {
            id: "hkcu64:RustRover".to_string(),
            name: "JetBrains RustRover 2025.3 (64-bit)".to_string(),
            version: Some("2025.3".to_string()),
            publisher: Some("JetBrains s.r.o.".to_string()),
            bundle_id: None,
            install_path: Some(PathBuf::from(r"C:\Program Files\JetBrains\RustRover")),
            uninstall_command: Some(r#""C:\Program Files\JetBrains\RustRover\bin\Uninstall.exe""#.to_string()),
            size_bytes: 0,
            modified_epoch_secs: None,
            is_user_scope: false,
            can_trash_main_app: false,
            has_native_uninstaller: true,
            icon_path: None,
            icon_url: None,
        };

        let (items, _skipped) =
            scan_win_appdata_residuals(Some(&roaming), Some(&local), &app, &guard, None, &|_| 8192);

        assert!(items.iter().any(|it| it.path == vendor_target));
        assert!(!items.iter().any(|it| it.path == vendor_sibling));
        assert!(!items.iter().any(|it| it.path == local.join("JetBrains")));
        assert!(!items.iter().any(|it| it.path == app_roaming));
        assert!(items.iter().all(|it| !it.default_selected));

        // 通用停用词应用（如名为 "Studio"）绝不乱匹配
        let generic_app = AppEntry {
            id: "hkcu64:Studio".to_string(),
            name: "Studio".to_string(),
            version: None,
            publisher: Some("Microsoft Corporation".to_string()),
            bundle_id: None,
            install_path: None,
            uninstall_command: None,
            size_bytes: 0,
            modified_epoch_secs: None,
            is_user_scope: true,
            can_trash_main_app: false,
            has_native_uninstaller: false,
            icon_path: None,
            icon_url: None,
        };
        let (generic_items, _) = scan_win_appdata_residuals(
            Some(&roaming),
            Some(&local),
            &generic_app,
            &guard,
            None,
            &|_| 1024,
        );
        assert!(generic_items.is_empty());
    }
}
