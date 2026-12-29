use crate::measure::{
    inspect_metadata, is_cancelled, is_permission_denied, measure_path_physical_bytes,
};
use crate::model::{CleanScanReport, SkippedEntry};
use mintdisk_core::{CleanCandidate, CleanModule, RiskLevel, ScanCancelToken};
use mintdisk_safety::PathGuard;
use std::fs;
use std::path::PathBuf;
use std::time::Instant;

/// 声明式安全缓存清理规则（100% 独立原创，只纳入明确可安全重建的用户级缓存）。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CacheRule {
    pub id: String,
    pub label: String,
    pub path: PathBuf,
    /// 若为 `true`，列出该目录内部子条目而非目录本身（例如用户 `Temp` 目录本身不可删）。
    pub scan_children: bool,
    pub risk: RiskLevel,
}

/// 返回当前平台内置的高置信度安全缓存规则集合。
/// 严禁纳入登录凭据、Cookie、书签、钥匙串、邮件或个人配置目录。
pub fn default_cache_rules() -> Vec<CacheRule> {
    let mut rules = Vec::new();

    #[cfg(target_os = "macos")]
    if let Some(home) = dirs::home_dir() {
        let mac_rules: &[(&str, &str, &str, bool, RiskLevel)] = &[
            (
                "mac_homebrew",
                "Homebrew 安装包下载缓存（可重新下载）",
                "Library/Caches/Homebrew",
                false,
                RiskLevel::Safe,
            ),
            (
                "mac_cocoapods",
                "CocoaPods 依赖下载缓存",
                "Library/Caches/CocoaPods",
                false,
                RiskLevel::Safe,
            ),
            (
                "mac_pip",
                "Python pip 下载缓存",
                "Library/Caches/pip",
                false,
                RiskLevel::Safe,
            ),
            (
                "mac_uv",
                "Python uv 下载缓存",
                "Library/Caches/uv",
                false,
                RiskLevel::Safe,
            ),
            (
                "mac_yarn",
                "Yarn 包下载缓存",
                "Library/Caches/Yarn",
                false,
                RiskLevel::Safe,
            ),
            (
                "mac_npm",
                "npm 下载缓存（_cacache）",
                ".npm/_cacache",
                false,
                RiskLevel::Safe,
            ),
            (
                "mac_chrome_cache",
                "Google Chrome 临时网页缓存（不含书签/密码/登录态）",
                "Library/Caches/Google/Chrome",
                false,
                RiskLevel::Safe,
            ),
            (
                "mac_edge_cache",
                "Microsoft Edge 临时网页缓存（不含书签/密码/登录态）",
                "Library/Caches/Microsoft Edge",
                false,
                RiskLevel::Safe,
            ),
            (
                "mac_firefox_cache",
                "Firefox 临时网页缓存（不含书签/密码/登录态）",
                "Library/Caches/Firefox",
                false,
                RiskLevel::Safe,
            ),
            (
                "mac_diagnostic_reports",
                "用户级诊断崩溃报告日志",
                "Library/Logs/DiagnosticReports",
                true,
                RiskLevel::Review,
            ),
        ];

        for &(id, label, rel, scan_children, risk) in mac_rules {
            rules.push(CacheRule {
                id: id.to_string(),
                label: label.to_string(),
                path: home.join(rel),
                scan_children,
                risk,
            });
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(local_app) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            let win_local_rules: &[(&str, &str, &str, bool, RiskLevel)] = &[
                (
                    "win_user_temp",
                    "当前用户临时文件（Temp 目录内容）",
                    "Temp",
                    true,
                    RiskLevel::Review,
                ),
                (
                    "win_pip",
                    "Python pip 下载缓存",
                    r"pip\Cache",
                    false,
                    RiskLevel::Safe,
                ),
                (
                    "win_uv",
                    "Python uv 下载缓存",
                    r"uv\cache",
                    false,
                    RiskLevel::Safe,
                ),
                (
                    "win_npm_local",
                    "npm 下载缓存（_cacache）",
                    r"npm-cache\_cacache",
                    false,
                    RiskLevel::Safe,
                ),
                (
                    "win_yarn",
                    "Yarn 包下载缓存",
                    r"Yarn\Cache",
                    false,
                    RiskLevel::Safe,
                ),
                (
                    "win_chrome_cache",
                    "Google Chrome 临时网页缓存（不含书签/密码/登录态）",
                    r"Google\Chrome\User Data\Default\Cache\Cache_Data",
                    false,
                    RiskLevel::Safe,
                ),
                (
                    "win_chrome_code_cache",
                    "Google Chrome 脚本编译缓存",
                    r"Google\Chrome\User Data\Default\Code Cache",
                    false,
                    RiskLevel::Safe,
                ),
                (
                    "win_edge_cache",
                    "Microsoft Edge 临时网页缓存（不含书签/密码/登录态）",
                    r"Microsoft\Edge\User Data\Default\Cache\Cache_Data",
                    false,
                    RiskLevel::Safe,
                ),
                (
                    "win_edge_code_cache",
                    "Microsoft Edge 脚本编译缓存",
                    r"Microsoft\Edge\User Data\Default\Code Cache",
                    false,
                    RiskLevel::Safe,
                ),
                (
                    "win_crash_dumps",
                    "应用程序本地崩溃转储文件（CrashDumps）",
                    "CrashDumps",
                    true,
                    RiskLevel::Review,
                ),
            ];

            for &(id, label, rel, scan_children, risk) in win_local_rules {
                rules.push(CacheRule {
                    id: id.to_string(),
                    label: label.to_string(),
                    path: local_app.join(rel),
                    scan_children,
                    risk,
                });
            }
        }

        if let Some(roaming) = std::env::var_os("APPDATA").map(PathBuf::from) {
            rules.push(CacheRule {
                id: "win_npm_roaming".to_string(),
                label: "npm 下载缓存（Roaming/_cacache）".to_string(),
                path: roaming.join(r"npm-cache\_cacache"),
                scan_children: false,
                risk: RiskLevel::Safe,
            });
        }
    }

    rules
}

/// 按当前平台默认安全规则执行只读缓存扫描。
pub fn scan_caches(guard: &PathGuard, cancel: Option<&ScanCancelToken>) -> CleanScanReport {
    let rules = default_cache_rules();
    scan_cache_rules(&rules, guard, cancel)
}

/// 按指定缓存规则清单执行只读扫描，所有命中路径强制经过 `PathGuard` 与白名单校验。
pub fn scan_cache_rules(
    rules: &[CacheRule],
    guard: &PathGuard,
    cancel: Option<&ScanCancelToken>,
) -> CleanScanReport {
    let started = Instant::now();
    let mut report = CleanScanReport::default();

    for rule in rules {
        if is_cancelled(cancel) {
            report.cancelled = true;
            break;
        }

        let info = match inspect_metadata(&rule.path) {
            Ok(i) => i,
            Err(err) => {
                if is_permission_denied(&err) {
                    report.access_denied_count += 1;
                }
                continue;
            }
        };
        if info.is_symlink_or_reparse {
            report.protected_skipped.push(SkippedEntry {
                path: rule.path.clone(),
                reason: "缓存规则目标为符号链接或重解析点，已安全跳过".to_string(),
            });
            continue;
        }

        if rule.scan_children {
            let entries = match fs::read_dir(&rule.path) {
                Ok(rd) => rd,
                Err(err) => {
                    if is_permission_denied(&err) {
                        report.access_denied_count += 1;
                    }
                    continue;
                }
            };

            for entry_res in entries {
                if is_cancelled(cancel) {
                    report.cancelled = true;
                    break;
                }
                let Ok(entry) = entry_res else {
                    continue;
                };
                if entry.file_type().map(|t| t.is_symlink()).unwrap_or(true) {
                    continue;
                }
                evaluate_cache_target(entry.path(), rule, guard, cancel, &mut report);
            }
        } else {
            evaluate_cache_target(rule.path.clone(), rule, guard, cancel, &mut report);
        }
    }

    report.finalize(started);
    report
}

fn evaluate_cache_target(
    target: PathBuf,
    rule: &CacheRule,
    guard: &PathGuard,
    cancel: Option<&ScanCancelToken>,
    report: &mut CleanScanReport,
) {
    if let Err(violation) = guard.validate_path_rules(&target) {
        report.protected_skipped.push(SkippedEntry {
            path: target,
            reason: violation.to_string(),
        });
        return;
    }

    let (size_bytes, denied) = measure_path_physical_bytes(&target, cancel);
    report.access_denied_count = report.access_denied_count.saturating_add(denied);
    if size_bytes == 0 || is_cancelled(cancel) {
        return;
    }

    report.candidates.push(CleanCandidate {
        path: target,
        size_bytes,
        module: CleanModule::Cache,
        risk: rule.risk,
        reason: rule.label.clone(),
        default_selected: rule.risk == RiskLevel::Safe,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use mintdisk_core::Whitelist;
    use mintdisk_safety::GuardContext;
    use tempfile::tempdir;

    #[test]
    fn scans_safe_cache_rules_and_honors_whitelist_and_children_mode() {
        let tmp = tempdir().expect("tempdir");
        let fake_home = tmp.path().join("home");
        let pip_cache = fake_home.join("cache_pip");
        let temp_root = fake_home.join("user_temp");
        let protected_cache = fake_home.join("cache_keep");

        fs::create_dir_all(&pip_cache).expect("pip");
        fs::create_dir_all(&temp_root).expect("temp");
        fs::create_dir_all(&protected_cache).expect("keep");

        fs::write(pip_cache.join("wheel.whl"), vec![1u8; 8192]).expect("write wheel");
        fs::write(temp_root.join("stale.tmp"), vec![2u8; 4096]).expect("write tmp");
        fs::write(protected_cache.join("data.bin"), vec![3u8; 4096]).expect("write keep");

        let mut wl = Whitelist::new();
        wl.add(protected_cache.clone());
        let guard = PathGuard::new(GuardContext {
            home_dir: Some(fake_home),
            app_data_dir: Some(tmp.path().join("app_data")),
            whitelist: wl,
            system_drive: None,
            appdata_dir: None,
            local_appdata_dir: None,
            onedrive_dirs: Vec::new(),
        });

        let rules = vec![
            CacheRule {
                id: "test_pip".to_string(),
                label: "pip 测试缓存".to_string(),
                path: pip_cache.clone(),
                scan_children: false,
                risk: RiskLevel::Safe,
            },
            CacheRule {
                id: "test_temp".to_string(),
                label: "临时目录内容".to_string(),
                path: temp_root.clone(),
                scan_children: true,
                risk: RiskLevel::Review,
            },
            CacheRule {
                id: "test_protected".to_string(),
                label: "被白名单保护的缓存".to_string(),
                path: protected_cache.clone(),
                scan_children: false,
                risk: RiskLevel::Safe,
            },
        ];

        let report = scan_cache_rules(&rules, &guard, None);
        assert_eq!(report.candidates.len(), 2);
        assert!(report.candidates.iter().any(|c| c.path == pip_cache && c.default_selected));
        assert!(
            report
                .candidates
                .iter()
                .any(|c| c.path == temp_root.join("stale.tmp") && !c.default_selected)
        );
        assert!(
            report
                .protected_skipped
                .iter()
                .any(|s| s.path == protected_cache)
        );
    }
}
