use crate::measure::{days_since, inspect_metadata, is_cancelled, is_permission_denied};
use crate::model::{CleanScanReport, SkippedEntry};
use mintdisk_core::{CleanCandidate, CleanModule, RiskLevel, ScanCancelToken};
use mintdisk_safety::PathGuard;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

const INSTALLER_EXTENSIONS: &[&str] = &["dmg", "pkg", "exe", "msi", "msix", "appx"];

/// 旧安装包扫描选项。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstallerOptions {
    pub roots: Vec<PathBuf>,
    /// 至少存放多少天才列为旧安装包（默认 30 天）。
    pub min_age_days: u32,
    /// 最大递归深度（默认 2 层，仅覆盖下载/桌面常见放置层级）。
    pub max_depth: usize,
}

impl InstallerOptions {
    /// 使用系统默认的「下载」与「桌面」目录构建扫描配置。
    pub fn default_user_dirs(min_age_days: u32) -> Self {
        let mut roots = Vec::new();
        if let Some(dl) = dirs::download_dir() {
            roots.push(dl);
        }
        if let Some(desktop) = dirs::desktop_dir()
            && !roots.contains(&desktop)
        {
            roots.push(desktop);
        }
        Self {
            roots,
            min_age_days,
            max_depth: 2,
        }
    }
}

/// 扫描下载与桌面目录中的旧安装包（全部标为 `Review` 且默认不勾选，等待人工核对后移入回收站）。
pub fn scan_installers(
    options: &InstallerOptions,
    guard: &PathGuard,
    cancel: Option<&ScanCancelToken>,
) -> CleanScanReport {
    let started = Instant::now();
    let now = SystemTime::now();
    let mut report = CleanScanReport::default();

    for root in &options.roots {
        if is_cancelled(cancel) {
            report.cancelled = true;
            break;
        }
        let Ok(root_info) = inspect_metadata(root) else {
            continue;
        };
        if root_info.is_symlink_or_reparse {
            continue;
        }
        scan_dir_for_installers(root, root_info.device_id, 0, options, guard, cancel, now, &mut report);
    }

    if is_cancelled(cancel) {
        report.cancelled = true;
    }
    report.finalize(started);
    report
}

#[allow(clippy::too_many_arguments)]
fn scan_dir_for_installers(
    dir: &Path,
    root_dev: Option<u64>,
    depth: usize,
    options: &InstallerOptions,
    guard: &PathGuard,
    cancel: Option<&ScanCancelToken>,
    now: SystemTime,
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

        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }

        let path = entry.path();
        if guard.whitelist().contains(&path) {
            report.protected_skipped.push(SkippedEntry {
                path,
                reason: "命中用户自定义白名单，已跳过".to_string(),
            });
            continue;
        }

        let Ok(info) = inspect_metadata(&path) else {
            continue;
        };
        if info.is_symlink_or_reparse || info.is_cloud_placeholder {
            continue;
        }

        if ft.is_dir() {
            if let (Some(r_dev), Some(c_dev)) = (root_dev, info.device_id)
                && r_dev != c_dev
            {
                continue;
            }
            scan_dir_for_installers(
                &path,
                root_dev,
                depth + 1,
                options,
                guard,
                cancel,
                now,
                report,
            );
            continue;
        }

        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        let ext_lower = ext.to_ascii_lowercase();
        if !INSTALLER_EXTENSIONS.contains(&ext_lower.as_str()) {
            continue;
        }

        let age_days = fs::symlink_metadata(&path)
            .ok()
            .and_then(|m| m.modified().ok())
            .map_or(0, |t| days_since(t, now));
        if age_days < u64::from(options.min_age_days) {
            continue;
        }

        if let Err(violation) = guard.validate_path_rules(&path) {
            report.protected_skipped.push(SkippedEntry {
                path,
                reason: violation.to_string(),
            });
            continue;
        }

        if info.physical_bytes == 0 {
            continue;
        }

        report.candidates.push(CleanCandidate {
            path,
            size_bytes: info.physical_bytes,
            module: CleanModule::Installer,
            risk: RiskLevel::Review,
            reason: format!(
                "旧安装包（.{ext_lower}）· 存放已 {age_days} 天，默认不勾选，移入回收站/废纸篓可还原"
            ),
            default_selected: false,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mintdisk_core::Whitelist;
    use mintdisk_safety::GuardContext;
    use tempfile::tempdir;

    #[test]
    fn finds_installers_as_review_and_never_auto_selects() {
        let tmp = tempdir().expect("tempdir");
        let downloads = tmp.path().join("home").join("Downloads");
        fs::create_dir_all(&downloads).expect("create downloads");

        let dmg = downloads.join("AppSetup.DMG");
        let doc = downloads.join("notes.txt");
        fs::write(&dmg, vec![9u8; 8192]).expect("write dmg");
        fs::write(&doc, b"hello").expect("write txt");

        let guard = PathGuard::new(GuardContext {
            home_dir: Some(tmp.path().join("home")),
            app_data_dir: Some(tmp.path().join("app_data")),
            whitelist: Whitelist::new(),
            system_drive: None,
            appdata_dir: None,
            local_appdata_dir: None,
            onedrive_dirs: Vec::new(),
        });

        let report = scan_installers(
            &InstallerOptions {
                roots: vec![downloads],
                min_age_days: 0,
                max_depth: 2,
            },
            &guard,
            None,
        );

        assert_eq!(report.candidates.len(), 1);
        assert_eq!(report.candidates[0].path, dmg);
        assert_eq!(report.candidates[0].risk, RiskLevel::Review);
        assert!(!report.candidates[0].default_selected);
    }
}
