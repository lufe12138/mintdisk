use crate::measure::{
    days_since, inspect_metadata, is_cancelled, is_permission_denied, measure_path_physical_bytes,
};
use crate::model::{CleanScanReport, SkippedEntry};
use mintdisk_core::{CleanCandidate, CleanModule, RiskLevel, ScanCancelToken};
use mintdisk_safety::PathGuard;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

/// 绝不向下遍历的内部元数据/版本控制目录名。
const SKIP_TRAVERSE_DIRS: &[&str] = &[".git", ".hg", ".svn"];

/// 活跃度评估时跳过的常见构建产物目录名，避免把构建产物自身时间误当成源码修改时间。
const ARTIFACT_DIR_NAMES: &[&str] = &[
    "target",
    "node_modules",
    ".next",
    ".nuxt",
    "dist",
    ".gradle",
    "build",
    ".venv",
    "venv",
    "__pycache__",
    ".pytest_cache",
    "bin",
    "obj",
];

/// 开发者构建产物（Purge）扫描选项。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PurgeOptions {
    /// 待扫描的代码根目录列表。
    pub roots: Vec<PathBuf>,
    /// 近期活跃项目保护天数：在此天数内修改过源码的项目默认不勾选并标为 Review（默认 7 天）。
    pub active_project_days: u32,
    /// 最大递归扫描深度（默认 8 层，防止病态嵌套目录）。
    pub max_depth: usize,
    /// macOS 下是否一并扫描 `~/Library/Developer/Xcode/DerivedData`。
    pub include_xcode_derived_data: bool,
}

impl Default for PurgeOptions {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            active_project_days: 7,
            max_depth: 8,
            include_xcode_derived_data: cfg!(target_os = "macos"),
        }
    }
}

/// 扫描开发者构建产物（严格只读，找到产物目录后立即剪枝不重复下钻）。
pub fn scan_purge(
    options: &PurgeOptions,
    guard: &PathGuard,
    cancel: Option<&ScanCancelToken>,
) -> CleanScanReport {
    let started = Instant::now();
    let now = SystemTime::now();
    let mut report = CleanScanReport::default();
    let mut seen_candidates: HashSet<PathBuf> = HashSet::new();

    for root in &options.roots {
        if is_cancelled(cancel) {
            report.cancelled = true;
            break;
        }
        let Ok(root_info) = inspect_metadata(root) else {
            continue;
        };
        if root_info.is_symlink_or_reparse {
            report.protected_skipped.push(SkippedEntry {
                path: root.clone(),
                reason: "扫描根目录是符号链接或重解析点，已安全跳过".to_string(),
            });
            continue;
        }

        scan_dir_for_artifacts(
            root,
            root_info.device_id,
            0,
            options,
            guard,
            cancel,
            now,
            &mut seen_candidates,
            &mut report,
        );
    }

    #[cfg(target_os = "macos")]
    if options.include_xcode_derived_data && !is_cancelled(cancel) {
        scan_xcode_derived_data(options, guard, cancel, now, &mut seen_candidates, &mut report);
    }

    if is_cancelled(cancel) {
        report.cancelled = true;
    }
    report.finalize(started);
    report
}

#[allow(clippy::too_many_arguments)]
fn scan_dir_for_artifacts(
    dir: &Path,
    root_dev: Option<u64>,
    depth: usize,
    options: &PurgeOptions,
    guard: &PathGuard,
    cancel: Option<&ScanCancelToken>,
    now: SystemTime,
    seen_candidates: &mut HashSet<PathBuf>,
    report: &mut CleanScanReport,
) {
    if depth > options.max_depth || is_cancelled(cancel) {
        return;
    }

    let entries = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(err) => {
            if is_permission_denied(&err) {
                report.access_denied_count += 1;
            }
            return;
        }
    };

    let mut sibling_file_names: Vec<String> = Vec::new();
    let mut sub_dirs: Vec<(String, PathBuf)> = Vec::new();

    for entry_res in entries {
        if is_cancelled(cancel) {
            return;
        }
        let entry = match entry_res {
            Ok(e) => e,
            Err(err) => {
                if is_permission_denied(&err) {
                    report.access_denied_count += 1;
                }
                continue;
            }
        };

        let ft = match entry.file_type() {
            Ok(t) => t,
            Err(_) => continue,
        };
        if ft.is_symlink() {
            continue;
        }

        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();

        if ft.is_dir() {
            if SKIP_TRAVERSE_DIRS.contains(&name.as_str()) {
                continue;
            }
            let Ok(info) = inspect_metadata(&path) else {
                continue;
            };
            if info.is_symlink_or_reparse {
                continue;
            }
            if let (Some(r_dev), Some(c_dev)) = (root_dev, info.device_id)
                && r_dev != c_dev
            {
                continue;
            }
            sub_dirs.push((name, path));
        } else {
            sibling_file_names.push(name);
        }
    }

    let mut project_inactive_cache: Option<u64> = None;

    for (child_name, child_path) in sub_dirs {
        if is_cancelled(cancel) {
            return;
        }

        // 先检查是否命中用户白名单（命中则直接跳过并不再下钻）
        if guard.whitelist().contains(&child_path) {
            report.protected_skipped.push(SkippedEntry {
                path: child_path,
                reason: "命中用户自定义白名单，已跳过".to_string(),
            });
            continue;
        }

        if let Some(artifact_label) = detect_artifact_kind(&child_name, &sibling_file_names) {
            // 命中构建产物：立即校验 PathGuard 并统计大小，随后剪枝不向下嵌套匹配
            if let Err(violation) = guard.validate_path_rules(&child_path) {
                report.protected_skipped.push(SkippedEntry {
                    path: child_path,
                    reason: violation.to_string(),
                });
                continue;
            }

            if !seen_candidates.insert(child_path.clone()) {
                continue;
            }

            let (size_bytes, denied) = measure_path_physical_bytes(&child_path, cancel);
            report.access_denied_count = report.access_denied_count.saturating_add(denied);
            if size_bytes == 0 || is_cancelled(cancel) {
                continue;
            }

            let inactive_days =
                *project_inactive_cache.get_or_insert_with(|| measure_project_inactive_days(dir, now));
            let is_active = inactive_days < u64::from(options.active_project_days);

            let (risk, default_selected, reason) = if is_active {
                (
                    RiskLevel::Review,
                    false,
                    format!(
                        "{artifact_label} · 近期活跃（{inactive_days} 天前有改动，默认不勾选）"
                    ),
                )
            } else {
                (
                    RiskLevel::Safe,
                    true,
                    format!("{artifact_label} · 已静默 {inactive_days} 天，可安全重建"),
                )
            };

            report.candidates.push(CleanCandidate {
                path: child_path,
                size_bytes,
                module: CleanModule::Purge,
                risk,
                reason,
                default_selected,
            });
        } else {
            scan_dir_for_artifacts(
                &child_path,
                root_dev,
                depth + 1,
                options,
                guard,
                cancel,
                now,
                seen_candidates,
                report,
            );
        }
    }
}

/// 严格特征匹配：只有“构建目录名 + 同级项目标志文件”同时存在，才判定为可安全重建的构建产物。
fn detect_artifact_kind(dir_name: &str, sibling_files: &[String]) -> Option<&'static str> {
    let has_exact = |expected: &str| {
        sibling_files.iter().any(|f| {
            #[cfg(windows)]
            {
                f.eq_ignore_ascii_case(expected)
            }
            #[cfg(not(windows))]
            {
                f == expected
            }
        })
    };
    let has_ext = |ext_with_dot: &str| {
        sibling_files.iter().any(|f| {
            f.len() > ext_with_dot.len()
                && f[f.len() - ext_with_dot.len()..].eq_ignore_ascii_case(ext_with_dot)
        })
    };

    match dir_name {
        "target" if has_exact("Cargo.toml") => Some("Rust 构建产物（Cargo.toml）"),
        "target" if has_exact("pom.xml") => Some("Maven 构建产物（pom.xml）"),
        "node_modules" if has_exact("package.json") => Some("Node.js 依赖目录（package.json）"),
        ".next" if has_exact("package.json") => Some("Next.js 构建缓存（package.json）"),
        ".nuxt" if has_exact("package.json") => Some("Nuxt 构建缓存（package.json）"),
        "dist" if has_exact("package.json") => Some("前端构建产物（package.json）"),
        ".gradle" if has_exact("build.gradle") || has_exact("build.gradle.kts") => {
            Some("Gradle 构建缓存")
        }
        "build" if has_exact("build.gradle") || has_exact("build.gradle.kts") => {
            Some("Gradle 构建产物")
        }
        ".venv" | "venv"
            if has_exact("pyproject.toml")
                || has_exact("requirements.txt")
                || has_exact("setup.py") =>
        {
            Some("Python 虚拟环境")
        }
        "__pycache__" | ".pytest_cache"
            if has_exact("pyproject.toml")
                || has_exact("requirements.txt")
                || has_exact("setup.py")
                || has_ext(".py") =>
        {
            Some("Python 字节码/测试缓存")
        }
        "bin" | "obj" if has_ext(".csproj") || has_ext(".fsproj") => Some(".NET 构建产物"),
        _ => None,
    }
}

/// 评估项目最近一次源码修改距今的天数（跳过构建产物与 `.git`，最多巡检 400 项保证瞬时返回）。
fn measure_project_inactive_days(project_root: &Path, now: SystemTime) -> u64 {
    let mut latest = fs::symlink_metadata(project_root)
        .ok()
        .and_then(|m| m.modified().ok());
    let mut inspected = 0usize;
    let mut stack = vec![(project_root.to_path_buf(), 0usize)];

    while let Some((dir, depth)) = stack.pop() {
        if depth > 3 || inspected >= 400 {
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if inspected >= 400 {
                break;
            }
            inspected += 1;

            let name = entry.file_name().to_string_lossy().into_owned();
            if SKIP_TRAVERSE_DIRS.contains(&name.as_str())
                || ARTIFACT_DIR_NAMES.contains(&name.as_str())
            {
                continue;
            }

            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }

            let path = entry.path();
            if let Ok(meta) = fs::symlink_metadata(&path)
                && let Ok(modified) = meta.modified()
            {
                latest = Some(match latest {
                    Some(prev) if prev > modified => prev,
                    _ => modified,
                });
            }

            if ft.is_dir() && depth < 3 {
                stack.push((path, depth + 1));
            }
        }
    }

    latest.map_or(u64::MAX, |t| days_since(t, now))
}

#[cfg(target_os = "macos")]
fn scan_xcode_derived_data(
    options: &PurgeOptions,
    guard: &PathGuard,
    cancel: Option<&ScanCancelToken>,
    now: SystemTime,
    seen_candidates: &mut HashSet<PathBuf>,
    report: &mut CleanScanReport,
) {
    let Some(home) = dirs::home_dir() else {
        return;
    };
    let derived_root = home.join("Library/Developer/Xcode/DerivedData");
    if !derived_root.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(&derived_root) else {
        return;
    };

    for entry in entries.flatten() {
        if is_cancelled(cancel) {
            return;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() || !ft.is_dir() {
            continue;
        }
        let path = entry.path();
        if let Err(violation) = guard.validate_path_rules(&path) {
            report.protected_skipped.push(SkippedEntry {
                path,
                reason: violation.to_string(),
            });
            continue;
        }
        if !seen_candidates.insert(path.clone()) {
            continue;
        }
        let (size_bytes, denied) = measure_path_physical_bytes(&path, cancel);
        report.access_denied_count = report.access_denied_count.saturating_add(denied);
        if size_bytes == 0 || is_cancelled(cancel) {
            continue;
        }

        let inactive_days = fs::symlink_metadata(&path)
            .ok()
            .and_then(|m| m.modified().ok())
            .map_or(0, |t| days_since(t, now));
        let is_active = inactive_days < u64::from(options.active_project_days);

        report.candidates.push(CleanCandidate {
            path,
            size_bytes,
            module: CleanModule::Purge,
            risk: if is_active {
                RiskLevel::Review
            } else {
                RiskLevel::Safe
            },
            reason: if is_active {
                format!("Xcode DerivedData 构建缓存 · 近期活跃（{inactive_days} 天前使用，默认不勾选）")
            } else {
                format!("Xcode DerivedData 构建缓存 · 已静默 {inactive_days} 天，可安全重建")
            },
            default_selected: !is_active,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mintdisk_core::Whitelist;
    use mintdisk_safety::GuardContext;
    use tempfile::tempdir;

    fn test_guard(base: &Path, whitelist: Whitelist) -> PathGuard {
        PathGuard::new(GuardContext {
            home_dir: Some(base.join("home")),
            app_data_dir: Some(base.join("app_data")),
            whitelist,
            system_drive: None,
            appdata_dir: None,
            local_appdata_dir: None,
            onedrive_dirs: Vec::new(),
        })
    }

    #[test]
    fn matches_only_verified_project_artifacts_and_prunes_nested_matches() {
        let tmp = tempdir().expect("tempdir");
        let work = tmp.path().join("home").join("dev");

        // 合法 Rust 项目 + 嵌套伪装 node_modules（必须剪枝，不重复列出）
        let rust_proj = work.join("my_crate");
        let nested_inside_target = rust_proj.join("target").join("sub").join("node_modules");
        fs::create_dir_all(&nested_inside_target).expect("create nested");
        fs::write(rust_proj.join("Cargo.toml"), b"[package]\nname=\"demo\"").expect("cargo toml");
        fs::write(rust_proj.join("target").join("sub").join("package.json"), b"{}").expect("pkg");
        fs::write(nested_inside_target.join("blob.bin"), vec![1u8; 8192]).expect("blob");

        // 无项目标志文件的普通 `dist/` 目录，严禁误判
        let decoy_dist = work.join("notes").join("dist");
        fs::create_dir_all(&decoy_dist).expect("create decoy");
        fs::write(decoy_dist.join("report.pdf"), vec![2u8; 8192]).expect("pdf");

        let guard = test_guard(tmp.path(), Whitelist::new());
        let opts = PurgeOptions {
            roots: vec![work],
            active_project_days: 7,
            max_depth: 8,
            include_xcode_derived_data: false,
        };
        let report = scan_purge(&opts, &guard, None);

        assert_eq!(report.candidates.len(), 1);
        assert_eq!(report.candidates[0].path, rust_proj.join("target"));
        // 刚创建的项目属于 7 天内活跃项目，必须默认不勾选并标为 Review
        assert_eq!(report.candidates[0].risk, RiskLevel::Review);
        assert!(!report.candidates[0].default_selected);
    }

    #[test]
    fn skips_whitelisted_projects_and_respects_zero_day_threshold() {
        let tmp = tempdir().expect("tempdir");
        let work = tmp.path().join("home").join("dev");

        let kept_proj = work.join("keep_me");
        fs::create_dir_all(kept_proj.join("node_modules")).expect("create kept");
        fs::write(kept_proj.join("package.json"), b"{}").expect("pkg");
        fs::write(kept_proj.join("node_modules").join("a.js"), vec![1u8; 4096]).expect("js");

        let clean_proj = work.join("clean_me");
        fs::create_dir_all(clean_proj.join("node_modules")).expect("create clean");
        fs::write(clean_proj.join("package.json"), b"{}").expect("pkg");
        fs::write(clean_proj.join("node_modules").join("b.js"), vec![1u8; 4096]).expect("js");

        let mut wl = Whitelist::new();
        wl.add(kept_proj.clone());
        let guard = test_guard(tmp.path(), wl);

        let opts = PurgeOptions {
            roots: vec![work],
            active_project_days: 0,
            max_depth: 6,
            include_xcode_derived_data: false,
        };
        let report = scan_purge(&opts, &guard, None);

        assert_eq!(report.candidates.len(), 1);
        assert_eq!(report.candidates[0].path, clean_proj.join("node_modules"));
        assert_eq!(report.candidates[0].risk, RiskLevel::Safe);
        assert!(report.candidates[0].default_selected);
        assert!(
            report
                .protected_skipped
                .iter()
                .any(|s| s.path == kept_proj)
        );
    }
}
