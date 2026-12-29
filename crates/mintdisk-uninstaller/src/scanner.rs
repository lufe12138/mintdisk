#[cfg(target_os = "macos")]
use crate::matcher::scan_mac_library_residuals;
#[cfg(target_os = "windows")]
use crate::matcher::scan_win_appdata_residuals;
use crate::model::{
    AppEntry, AppInspectReport, AppListReport, MatchConfidence, ResidualItem, ResidualKind,
    SkippedResidual,
};
use mintdisk_core::{PlatformAppRecord, RiskLevel, ScanCancelToken};
use mintdisk_safety::PathGuard;
use std::fs;
use std::path::Path;
use std::time::Instant;

/// 枚举本机已安装应用列表（严格只读；过滤 MintDisk 自身，按体积降序排列）。
pub fn list_installed_apps(cancel: Option<&ScanCancelToken>) -> AppListReport {
    let started = Instant::now();
    let raw_records = discover_platform_records();

    let filtered: Vec<PlatformAppRecord> = raw_records
        .into_iter()
        .filter(|rec| !is_self_app(rec))
        .collect();

    let mut apps = Vec::with_capacity(filtered.len());
    let mut cancelled = false;

    #[cfg(target_os = "macos")]
    {
        // macOS 上对 .app 主程序包并发统计物理占用，几十个应用通常在几百毫秒内完成
        let chunk_results: Vec<Option<AppEntry>> = std::thread::scope(|scope| {
            let max_workers = std::thread::available_parallelism()
                .map(|n| n.get().clamp(2, 8))
                .unwrap_or(4);
            let chunk_size = filtered.len().div_ceil(max_workers).max(1);
            let mut handles = Vec::new();
            for chunk in filtered.chunks(chunk_size) {
                handles.push(scope.spawn(move || {
                    let mut local = Vec::with_capacity(chunk.len());
                    for rec in chunk {
                        if cancel.is_some_and(ScanCancelToken::is_cancelled) {
                            local.push(None);
                            break;
                        }
                        let measured = rec
                            .install_path
                            .as_deref()
                            .map_or(0, |p| measure_path_physical_bytes(p, cancel));
                        local.push(Some(AppEntry::from_platform_record(rec.clone(), measured)));
                    }
                    local
                }));
            }
            let mut merged = Vec::new();
            for h in handles {
                if let Ok(mut part) = h.join() {
                    merged.append(&mut part);
                }
            }
            merged
        });

        for item in chunk_results {
            match item {
                Some(entry) => apps.push(entry),
                None => cancelled = true,
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        for rec in filtered {
            if cancel.is_some_and(ScanCancelToken::is_cancelled) {
                cancelled = true;
                break;
            }
            let measured = if rec.estimated_bytes > 0 {
                rec.estimated_bytes
            } else {
                0
            };
            apps.push(AppEntry::from_platform_record(rec, measured));
        }
    }

    apps.sort_by(|a, b| {
        b.size_bytes
            .cmp(&a.size_bytes)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });

    let total_size_bytes = apps
        .iter()
        .fold(0u64, |acc, app| acc.saturating_add(app.size_bytes));

    AppListReport {
        apps,
        total_size_bytes,
        duration_ms: started.elapsed().as_millis() as u64,
        cancelled: cancelled || cancel.is_some_and(ScanCancelToken::is_cancelled),
    }
}

/// 深度扫描单个应用的主程序与关联残留（只读预演；主程序之外的全部残留均强制默认不勾选）。
pub fn inspect_app_residuals(
    app: &AppEntry,
    guard: &PathGuard,
    cancel: Option<&ScanCancelToken>,
) -> AppInspectReport {
    let started = Instant::now();
    let mut items = Vec::new();
    let mut protected_skipped: Vec<SkippedResidual> = Vec::new();
    let measure = |path: &Path| measure_path_physical_bytes(path, cancel);

    // 1. macOS 主程序包（通过 PathGuard 校验后才纳入，默认勾选）
    if app.can_trash_main_app
        && let Some(app_path) = &app.install_path
        && app_path.exists()
    {
        match guard.validate_path_rules(app_path) {
            Ok(()) => {
                let bytes = if app.size_bytes > 0 {
                    app.size_bytes
                } else {
                    measure(app_path)
                };
                items.push(ResidualItem {
                    path: app_path.clone(),
                    size_bytes: bytes,
                    kind: ResidualKind::Application,
                    kind_label: ResidualKind::Application.label_zh().to_string(),
                    confidence: MatchConfidence::Exact,
                    reason: "应用程序本体（确认后移入废纸篓，随时可放回原处）".to_string(),
                    risk: RiskLevel::Review,
                    default_selected: true,
                });
            }
            Err(violation) => {
                protected_skipped.push(SkippedResidual {
                    path: app_path.clone(),
                    reason: violation.to_string(),
                });
            }
        }
    }

    // 2. 扫描当前平台的关联残留文件（全部强制 RiskLevel::Caution + default_selected: false）
    #[cfg(target_os = "macos")]
    if let Some(home) = dirs::home_dir() {
        let lib = home.join("Library");
        let (mut mac_items, mut mac_skipped) =
            scan_mac_library_residuals(&lib, app, guard, cancel, &measure);
        items.append(&mut mac_items);
        protected_skipped.append(&mut mac_skipped);
    }

    #[cfg(target_os = "windows")]
    {
        let roaming = std::env::var_os("APPDATA").map(std::path::PathBuf::from);
        let local = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from);
        let (mut win_items, mut win_skipped) = scan_win_appdata_residuals(
            roaming.as_deref(),
            local.as_deref(),
            app,
            guard,
            cancel,
            &measure,
        );
        items.append(&mut win_items);
        protected_skipped.append(&mut win_skipped);
    }

    // 主程序置顶，其余残留按体积降序排列
    items.sort_by(|a, b| {
        let a_main = a.kind == ResidualKind::Application;
        let b_main = b.kind == ResidualKind::Application;
        b_main
            .cmp(&a_main)
            .then_with(|| b.size_bytes.cmp(&a.size_bytes))
            .then_with(|| a.path.cmp(&b.path))
    });

    let total_bytes = items.iter().fold(0u64, |acc, it| acc.saturating_add(it.size_bytes));
    let residual_bytes = items
        .iter()
        .filter(|it| it.kind != ResidualKind::Application)
        .fold(0u64, |acc, it| acc.saturating_add(it.size_bytes));

    AppInspectReport {
        app: app.clone(),
        items,
        protected_skipped,
        total_bytes,
        residual_bytes,
        duration_ms: started.elapsed().as_millis() as u64,
        cancelled: cancel.is_some_and(ScanCancelToken::is_cancelled),
    }
}

/// 启动平台官方卸载程序（当前主要用于 Windows 注册表卸载命令）。
pub fn launch_native_uninstaller(app: &AppEntry) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let cmd = app
            .uninstall_command
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "该应用未提供系统官方卸载命令".to_string())?;
        mintdisk_platform_win::launch_uninstall_command(cmd)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = app;
        Err("当前平台请直接勾选应用本体与残留后移入废纸篓".to_string())
    }
}

fn discover_platform_records() -> Vec<PlatformAppRecord> {
    #[cfg(target_os = "macos")]
    {
        mintdisk_platform_mac::discover_installed_apps()
    }
    #[cfg(target_os = "windows")]
    {
        mintdisk_platform_win::discover_installed_apps()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Vec::new()
    }
}

fn is_self_app(rec: &PlatformAppRecord) -> bool {
    let low_name = rec.name.trim().to_ascii_lowercase();
    if low_name == "mintdisk" || low_name.starts_with("mintdisk ") {
        return true;
    }
    rec.bundle_id
        .as_deref()
        .is_some_and(|b| b.to_ascii_lowercase().contains("mintdisk"))
}

/// 迭代计算文件或目录物理占用（绝不跟随符号链接、不触发云盘占位文件下载）。
fn measure_path_physical_bytes(root: &Path, cancel: Option<&ScanCancelToken>) -> u64 {
    let Ok(meta) = fs::symlink_metadata(root) else {
        return 0;
    };
    if meta.file_type().is_symlink() {
        return 0;
    }
    if !meta.is_dir() {
        return file_physical_bytes(root, meta.len());
    }

    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if cancel.is_some_and(ScanCancelToken::is_cancelled) {
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if cancel.is_some_and(ScanCancelToken::is_cancelled) {
                break;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            if ft.is_dir() {
                #[cfg(windows)]
                if let Ok(info) = mintdisk_platform_win::inspect_file_metadata(&path)
                    && (info.is_symlink_or_reparse || info.is_cloud_placeholder)
                {
                    continue;
                }
                stack.push(path);
            } else {
                let fallback = entry.metadata().map(|m| m.len()).unwrap_or(0);
                total = total.saturating_add(file_physical_bytes(&path, fallback));
            }
        }
    }
    total
}

fn file_physical_bytes(path: &Path, fallback: u64) -> u64 {
    #[cfg(target_os = "macos")]
    {
        mintdisk_platform_mac::inspect_file_metadata(path)
            .map(|info| {
                if info.is_cloud_placeholder || info.is_symlink_or_reparse {
                    0
                } else {
                    info.physical_bytes
                }
            })
            .unwrap_or(fallback)
    }
    #[cfg(target_os = "windows")]
    {
        mintdisk_platform_win::inspect_file_metadata(path)
            .map(|info| {
                if info.is_cloud_placeholder || info.is_symlink_or_reparse {
                    0
                } else {
                    info.physical_bytes
                }
            })
            .unwrap_or(fallback)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = path;
        fallback
    }
}
