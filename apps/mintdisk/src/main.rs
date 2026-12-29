mod format;

use format::{print_analysis_report, print_clean_report};
use mintdisk_analyzer::{AnalyzeOptions, analyze_directory};
use mintdisk_cleaner::{
    CleanScanReport, InstallerOptions, PurgeOptions, scan_caches, scan_installers, scan_purge,
};
use mintdisk_core::{
    AppConfig, AppLogger, AppPaths, OperationAuditLog, PlatformTrash, build_diagnostic_report,
};
use mintdisk_safety::{GuardContext, PathGuard};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() -> ExitCode {
    let paths = match AppPaths::from_system() {
        Ok(p) => p,
        Err(err) => {
            eprintln!("初始化数据目录失败: {err}");
            return ExitCode::FAILURE;
        }
    };

    let logger = AppLogger::from_paths(&paths);
    logger.install_panic_hook();

    let config = match AppConfig::load_or_default(&paths) {
        Ok(cfg) => cfg,
        Err(err) => {
            logger.error("config", &format!("加载配置失败，回退默认配置: {err}"));
            eprintln!("警告：配置文件读取失败（{err}），已回退默认配置。");
            AppConfig::default()
        }
    };

    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--version" | "-V") => {
            println!("mintdisk {APP_VERSION}");
            ExitCode::SUCCESS
        }
        Some("--help" | "-h") | None => {
            print_help();
            ExitCode::SUCCESS
        }
        Some("analyze") => run_analyze(args.collect()),
        Some("purge") => run_purge(args.collect(), &paths, &config),
        Some("clean") => run_clean(args.collect(), &paths, &config),
        Some("diagnostics") => {
            let report = build_diagnostic_report(&paths, &config, APP_VERSION, 100);
            println!("{report}");
            ExitCode::SUCCESS
        }
        Some("history") => {
            let limit = args
                .next()
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(50);
            let audit = OperationAuditLog::from_paths(&paths);
            match audit.read_recent(limit) {
                Ok(lines) if lines.is_empty() => {
                    println!("暂无清理操作记录。");
                    ExitCode::SUCCESS
                }
                Ok(lines) => {
                    for line in lines {
                        println!("{line}");
                    }
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("读取操作审计日志失败: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("guard-check") => {
            let Some(raw_path) = args.next() else {
                eprintln!("用法: mintdisk guard-check <绝对路径>");
                return ExitCode::FAILURE;
            };
            let guard = PathGuard::new(GuardContext::from_system(Some(&paths), config.whitelist));
            let target = PathBuf::from(raw_path);
            let _trash = default_platform_trash();
            match guard.validate_path_rules(&target) {
                Ok(()) => {
                    println!("ALLOWED: 路径通过 PathGuard 基础安全校验（未执行任何删除）");
                    ExitCode::SUCCESS
                }
                Err(violation) => {
                    println!("BLOCKED: {violation}");
                    ExitCode::from(2)
                }
            }
        }
        Some(unknown) => {
            eprintln!("未知子命令: {unknown}");
            print_help();
            ExitCode::FAILURE
        }
    }
}

fn run_analyze(args: Vec<String>) -> ExitCode {
    let mut target: Option<PathBuf> = None;
    let mut top_files = 15usize;
    let mut dir_limit = 15usize;
    let mut as_json = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => as_json = true,
            "--top" => {
                i += 1;
                let Some(val) = args.get(i).and_then(|s| s.parse::<usize>().ok()) else {
                    eprintln!("参数错误: --top 需要非负整数");
                    return ExitCode::FAILURE;
                };
                top_files = val;
            }
            "--limit" => {
                i += 1;
                let Some(val) = args.get(i).and_then(|s| s.parse::<usize>().ok()) else {
                    eprintln!("参数错误: --limit 需要非负整数");
                    return ExitCode::FAILURE;
                };
                dir_limit = val;
            }
            flag if flag.starts_with('-') => {
                eprintln!("未知选项: {flag}");
                return ExitCode::FAILURE;
            }
            raw => {
                if target.is_none() {
                    target = Some(PathBuf::from(raw));
                }
            }
        }
        i += 1;
    }

    let root = match resolve_input_dir(target) {
        Ok(p) => p,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::FAILURE;
        }
    };

    let options = AnalyzeOptions {
        top_files_limit: top_files,
        ..AnalyzeOptions::default()
    };

    match analyze_directory(&root, &options, None, None) {
        Ok(report) => {
            if as_json {
                match serde_json::to_string_pretty(&report) {
                    Ok(json) => println!("{json}"),
                    Err(err) => {
                        eprintln!("序列化 JSON 失败: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                print_analysis_report(&report, dir_limit);
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("磁盘分析失败: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run_purge(args: Vec<String>, paths: &AppPaths, config: &AppConfig) -> ExitCode {
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut active_days = config.active_project_days;
    let mut include_xcode = cfg!(target_os = "macos");
    let mut as_json = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dry-run" => {} // 默认即为只读预演模式
            "--json" => as_json = true,
            "--no-xcode" => include_xcode = false,
            "--days" => {
                i += 1;
                let Some(val) = args.get(i).and_then(|s| s.parse::<u32>().ok()) else {
                    eprintln!("参数错误: --days 需要非负整数");
                    return ExitCode::FAILURE;
                };
                active_days = val;
            }
            flag if flag.starts_with('-') => {
                eprintln!("未知选项: {flag}");
                return ExitCode::FAILURE;
            }
            raw => match resolve_input_dir(Some(PathBuf::from(raw))) {
                Ok(p) => roots.push(p),
                Err(msg) => {
                    eprintln!("{msg}");
                    return ExitCode::FAILURE;
                }
            },
        }
        i += 1;
    }

    if roots.is_empty() {
        match resolve_input_dir(None) {
            Ok(cwd) => roots.push(cwd),
            Err(msg) => {
                eprintln!("{msg}");
                return ExitCode::FAILURE;
            }
        }
    }

    let guard = PathGuard::new(GuardContext::from_system(
        Some(paths),
        config.whitelist.clone(),
    ));
    let options = PurgeOptions {
        roots,
        active_project_days: active_days,
        include_xcode_derived_data: include_xcode,
        ..PurgeOptions::default()
    };

    let report = scan_purge(&options, &guard, None);
    if as_json {
        match serde_json::to_string_pretty(&report) {
            Ok(json) => println!("{json}"),
            Err(err) => {
                eprintln!("序列化 JSON 失败: {err}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        print_clean_report("MintDisk 开发者构建产物扫描（Purge）", &report);
    }
    ExitCode::SUCCESS
}

fn run_clean(args: Vec<String>, paths: &AppPaths, config: &AppConfig) -> ExitCode {
    let mut only_installers = false;
    let mut only_caches = false;
    let mut installer_days = config.old_installer_days;
    let mut as_json = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dry-run" => {} // 默认即为只读预演模式
            "--json" => as_json = true,
            "--installers" => only_installers = true,
            "--caches" => only_caches = true,
            "--installer-days" => {
                i += 1;
                let Some(val) = args.get(i).and_then(|s| s.parse::<u32>().ok()) else {
                    eprintln!("参数错误: --installer-days 需要非负整数");
                    return ExitCode::FAILURE;
                };
                installer_days = val;
            }
            flag => {
                eprintln!("未知选项: {flag}");
                return ExitCode::FAILURE;
            }
        }
        i += 1;
    }

    let scan_both = !only_installers && !only_caches;
    let guard = PathGuard::new(GuardContext::from_system(
        Some(paths),
        config.whitelist.clone(),
    ));
    let started = Instant::now();
    let mut merged = CleanScanReport::default();

    if scan_both || only_installers {
        let inst_opts = InstallerOptions::default_user_dirs(installer_days);
        merged.merge(scan_installers(&inst_opts, &guard, None));
    }
    if scan_both || only_caches {
        merged.merge(scan_caches(&guard, None));
    }
    merged.finalize(started);

    if as_json {
        match serde_json::to_string_pretty(&merged) {
            Ok(json) => println!("{json}"),
            Err(err) => {
                eprintln!("序列化 JSON 失败: {err}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        print_clean_report("MintDisk 智能清理预览（旧安装包 + 安全缓存）", &merged);
    }
    ExitCode::SUCCESS
}

fn resolve_input_dir(input: Option<PathBuf>) -> Result<PathBuf, String> {
    let raw = match input {
        Some(p) => p,
        None => std::env::current_dir().map_err(|e| format!("无法获取当前工作目录: {e}"))?,
    };
    let joined = if raw.is_absolute() {
        raw
    } else {
        let cwd = std::env::current_dir().map_err(|e| format!("无法获取当前工作目录: {e}"))?;
        cwd.join(raw)
    };
    // 清理路径中的 `.` 冗余片段（例如把 `/path/to/repo/.` 规整为 `/path/to/repo`）
    let mut cleaned = PathBuf::new();
    for comp in joined.components() {
        if !matches!(comp, std::path::Component::CurDir) {
            cleaned.push(comp.as_os_str());
        }
    }
    Ok(cleaned)
}

#[cfg(target_os = "macos")]
fn default_platform_trash() -> impl PlatformTrash {
    mintdisk_platform_mac::MacTrash
}

#[cfg(target_os = "windows")]
fn default_platform_trash() -> impl PlatformTrash {
    mintdisk_platform_win::WinTrash
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn default_platform_trash() -> impl PlatformTrash {
    struct UnsupportedTrash;
    impl PlatformTrash for UnsupportedTrash {
        fn move_to_trash(&self, _path: &std::path::Path) -> Result<(), mintdisk_core::TrashError> {
            Err(mintdisk_core::TrashError::UnsupportedRecycleBin(
                "当前平台尚未实现回收站适配".to_string(),
            ))
        }
    }
    UnsupportedTrash
}

fn print_help() {
    println!("MintDisk {APP_VERSION} — 极速、安全、零后台常驻的跨平台磁盘清理工具");
    println!();
    println!("当前可用命令（均严格只读预演，绝不自动删除任何文件）：");
    println!("  mintdisk analyze [PATH] [--top N] [--limit N] [--json]");
    println!("      高速并发分析目录物理占用、大目录与 Top 大文件（支持硬链接去重与云端防回拉）");
    println!("  mintdisk purge [PATH...] [--days N] [--no-xcode] [--dry-run] [--json]");
    println!("      只读扫描 Rust/Node/Java/Python/.NET/Xcode 等项目构建产物（默认保护 7 天活跃项目）");
    println!("  mintdisk clean [--installers] [--caches] [--installer-days N] [--dry-run] [--json]");
    println!("      只读扫描下载/桌面旧安装包与明确安全的用户级应用缓存");
    println!("  mintdisk guard-check <PATH>");
    println!("      检验指定路径是否会被 PathGuard 防误删闸门拦截");
    println!("  mintdisk history [N]");
    println!("      查看最近 N 条操作审计日志（默认 50 条）");
    println!("  mintdisk diagnostics");
    println!("      输出脱敏诊断排障报告");
    println!("  mintdisk --version");
    println!("      查看版本号");
}
