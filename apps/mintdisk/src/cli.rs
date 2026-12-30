use crate::format::{
    print_analysis_report, print_app_inspect_report, print_apps_report, print_clean_report,
    print_status_snapshot,
};
use mintdisk_analyzer::{AnalyzeOptions, analyze_directory};
use mintdisk_cleaner::{
    CleanScanReport, InstallerOptions, PurgeOptions, scan_caches, scan_installers, scan_purge,
};
use mintdisk_core::{AppConfig, AppPaths, OperationAuditLog, build_diagnostic_report};
use mintdisk_monitor::sample_once_with_rates;
use mintdisk_safety::{GuardContext, PathGuard};
use mintdisk_uninstaller::{inspect_app_residuals, list_installed_apps};
use mintdisk_updater::{UpdateStatus, check_for_updates};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn run_cli(args: Vec<String>, paths: &AppPaths, config: &AppConfig) -> ExitCode {
    let mut iter = args.into_iter();
    match iter.next().as_deref() {
        Some("--version" | "-V") => {
            println!("mintdisk {APP_VERSION}");
            ExitCode::SUCCESS
        }
        Some("--help" | "-h") => {
            print_help();
            ExitCode::SUCCESS
        }
        Some("analyze") => run_analyze(iter.collect()),
        Some("purge") => run_purge(iter.collect(), paths, config),
        Some("clean") => run_clean(iter.collect(), paths, config),
        Some("uninstall") => run_uninstall(iter.collect(), paths, config),
        Some("status") => run_status(iter.collect()),
        Some("update") => run_update(iter.collect()),
        Some("diagnostics") => {
            let report = build_diagnostic_report(paths, config, APP_VERSION, 100);
            println!("{report}");
            ExitCode::SUCCESS
        }
        Some("history") => {
            let limit = iter
                .next()
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(50);
            let audit = OperationAuditLog::from_paths(paths);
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
            let Some(raw_path) = iter.next() else {
                eprintln!("用法: mintdisk guard-check <绝对路径>");
                return ExitCode::FAILURE;
            };
            let guard = PathGuard::new(GuardContext::from_system(
                Some(paths),
                config.whitelist.clone(),
            ));
            let target = PathBuf::from(raw_path);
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
        None => {
            print_help();
            ExitCode::SUCCESS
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
            "--dry-run" => {}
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
            "--dry-run" => {}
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

fn run_uninstall(args: Vec<String>, paths: &AppPaths, config: &AppConfig) -> ExitCode {
    let mut query: Option<String> = None;
    let mut as_json = false;
    let mut limit = 30usize;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dry-run" => {}
            "--json" => as_json = true,
            "--limit" => {
                i += 1;
                let Some(val) = args.get(i).and_then(|s| s.parse::<usize>().ok()) else {
                    eprintln!("参数错误: --limit 需要非负整数");
                    return ExitCode::FAILURE;
                };
                limit = val;
            }
            flag if flag.starts_with('-') => {
                eprintln!("未知选项: {flag}");
                return ExitCode::FAILURE;
            }
            raw => {
                if query.is_none() {
                    query = Some(raw.to_string());
                }
            }
        }
        i += 1;
    }

    let list_report = list_installed_apps(None);
    let Some(app_query) = query else {
        if as_json {
            match serde_json::to_string_pretty(&list_report) {
                Ok(json) => println!("{json}"),
                Err(err) => {
                    eprintln!("序列化 JSON 失败: {err}");
                    return ExitCode::FAILURE;
                }
            }
        } else {
            print_apps_report(&list_report, limit);
        }
        return ExitCode::SUCCESS;
    };

    let q_low = app_query.to_ascii_lowercase();
    let matched = list_report
        .apps
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(&app_query))
        .or_else(|| {
            list_report
                .apps
                .iter()
                .find(|a| a.name.to_ascii_lowercase().contains(&q_low))
        });

    let Some(app) = matched else {
        eprintln!("未找到名称匹配「{app_query}」的已安装应用");
        return ExitCode::FAILURE;
    };

    let guard = PathGuard::new(GuardContext::from_system(
        Some(paths),
        config.whitelist.clone(),
    ));
    let inspect = inspect_app_residuals(app, &guard, None);
    if as_json {
        match serde_json::to_string_pretty(&inspect) {
            Ok(json) => println!("{json}"),
            Err(err) => {
                eprintln!("序列化 JSON 失败: {err}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        print_app_inspect_report(&inspect);
    }
    ExitCode::SUCCESS
}

fn run_status(args: Vec<String>) -> ExitCode {
    let mut as_json = false;
    for flag in args {
        match flag.as_str() {
            "--json" => as_json = true,
            other => {
                eprintln!("未知选项: {other}");
                return ExitCode::FAILURE;
            }
        }
    }
    let snapshot = sample_once_with_rates();
    if as_json {
        match serde_json::to_string_pretty(&snapshot) {
            Ok(json) => println!("{json}"),
            Err(err) => {
                eprintln!("序列化 JSON 失败: {err}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        print_status_snapshot(&snapshot);
    }
    ExitCode::SUCCESS
}

fn run_update(args: Vec<String>) -> ExitCode {
    let mut as_json = false;
    for flag in args {
        match flag.as_str() {
            "--check" => {}
            "--json" => as_json = true,
            other => {
                eprintln!("未知选项: {other}");
                return ExitCode::FAILURE;
            }
        }
    }
    match check_for_updates(APP_VERSION, None) {
        Ok(res) => {
            if as_json {
                match serde_json::to_string_pretty(&res) {
                    Ok(json) => println!("{json}"),
                    Err(err) => {
                        eprintln!("序列化 JSON 失败: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                println!("=== MintDisk 按需更新检查（HTTPS + 系统根证书）===");
                println!("当前版本: v{} ({})", res.current_version, res.target_key);
                match res.status {
                    UpdateStatus::Available => {
                        println!(
                            "发现新版本: v{}",
                            res.latest_version.as_deref().unwrap_or("unknown")
                        );
                        if let Some(notes) = res.notes.as_deref().filter(|s| !s.trim().is_empty()) {
                            println!("更新说明: {notes}");
                        }
                        if let Some(asset) = &res.asset {
                            println!("安装包  : {}", asset.filename);
                            println!("下载地址: {}", asset.url);
                            println!("SHA-256 : {}", asset.sha256);
                        }
                        println!("提示：打开 MintDisk 桌面端「设置 → 软件更新」可一键下载并自动完成 SHA-256 强校验。");
                    }
                    UpdateStatus::UpToDate => {
                        println!(
                            "状态: 已是最新版本（远程最新 v{}）",
                            res.latest_version.as_deref().unwrap_or(APP_VERSION)
                        );
                    }
                    UpdateStatus::NoReleasePublished => {
                        println!("状态: 仓库尚未发布正式 Release（当前为开发版本）");
                    }
                    UpdateStatus::UnsupportedTarget => {
                        println!(
                            "状态: 发现新版本 v{}，但暂未提供 {} 平台安装包",
                            res.latest_version.as_deref().unwrap_or("unknown"),
                            res.target_key
                        );
                    }
                }
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("检查更新失败: {err}");
            ExitCode::FAILURE
        }
    }
}

pub fn resolve_input_dir(input: Option<PathBuf>) -> Result<PathBuf, String> {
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
    let mut cleaned = PathBuf::new();
    for comp in joined.components() {
        if !matches!(comp, std::path::Component::CurDir) {
            cleaned.push(comp.as_os_str());
        }
    }
    Ok(cleaned)
}

fn print_help() {
    println!("MintDisk {APP_VERSION} — 极速、安全、零后台常驻的跨平台磁盘清理工具");
    println!();
    println!("用法:");
    println!("  mintdisk                      直接启动原生桌面图形界面（关窗即 0 MB 彻底退出）");
    println!("  mintdisk analyze [PATH] [--top N] [--limit N] [--json]");
    println!("      高速并发分析目录物理占用、大目录与 Top 大文件");
    println!("  mintdisk purge [PATH...] [--days N] [--no-xcode] [--dry-run] [--json]");
    println!("      只读扫描 Rust/Node/Java/Python/.NET/Xcode 等项目构建产物");
    println!("  mintdisk clean [--installers] [--caches] [--installer-days N] [--dry-run] [--json]");
    println!("      只读扫描下载/桌面旧安装包与明确安全的用户级应用缓存");
    println!("  mintdisk uninstall [APP_NAME] [--limit N] [--dry-run] [--json]");
    println!("      只读列出已安装应用或预览指定应用的关联残留项");
    println!("  mintdisk status [--json]");
    println!("      按需采样一次本机 CPU / 内存 / 磁盘 / 网络与 Top 进程状态");
    println!("  mintdisk update [--check] [--json]");
    println!("      按需通过 HTTPS 检查官方 GitHub Release 最新版本与 SHA-256 校验信息");
    println!("  mintdisk guard-check <PATH>   检验路径是否会被 PathGuard 防误删闸门拦截");
    println!("  mintdisk history [N]          查看最近 N 条操作审计日志（默认 50 条）");
    println!("  mintdisk diagnostics          输出脱敏诊断排障报告");
    println!("  mintdisk --version            查看版本号");
}
