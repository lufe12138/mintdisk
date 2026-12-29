use mintdisk_core::{
    AppConfig, AppLogger, AppPaths, OperationAuditLog, PlatformTrash, build_diagnostic_report,
};
use mintdisk_safety::{GuardContext, PathGuard};
use std::path::PathBuf;
use std::process::ExitCode;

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
    println!("当前已就绪命令（第 1 期安全底座与诊断基座）：");
    println!("  mintdisk --version            查看版本号");
    println!("  mintdisk diagnostics          输出脱敏诊断排障报告");
    println!("  mintdisk history [N]          查看最近 N 条操作审计日志（默认 50 条）");
    println!("  mintdisk guard-check <PATH>   以只读方式检测路径是否会被 PathGuard 拦截");
}
