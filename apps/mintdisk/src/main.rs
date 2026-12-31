mod bridge;
mod cli;
mod format;
mod gui;
mod self_uninstall;
mod tray;

use mintdisk_core::{AppConfig, AppLogger, AppPaths};
use std::process::ExitCode;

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

    let cli_args: Vec<String> = std::env::args().skip(1).collect();
    if cli_args.is_empty() {
        gui::run_gui(paths, logger, config)
    } else {
        cli::run_cli(cli_args, &paths, &config)
    }
}
