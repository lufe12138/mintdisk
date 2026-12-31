//! MintDisk 跨平台应用内一键干净卸载模块。
//!
//! - **Windows 标准安装版**：检测到同目录 Inno Setup 官方卸载程序 `unins000.exe` 时，
//!   自动剥离 `\\?\` 路径前缀并静默拉起 `/SILENT`（勾选清理数据时附加 `/PURGEDATA`），
//!   同时安全退出当前主窗口与托盘进程释放文件锁（若需 UAC 提权自动回退 `ShellExecuteW`）；
//! - **macOS `.app` 应用包**：停止全部任务与托盘监控，按勾选决定是否清理本地配置与审计日志，
//!   并通过系统原生废纸篓 API (`NSFileManager::trashItemAtURL`) 将 `MintDisk.app` 移入废纸篓后退出；
//! - **绿色便携版**：停止任务与托盘，按勾选清理本地数据后打开程序所在目录并自动退出。

use crate::bridge::BridgeState;
use mintdisk_core::{AppPaths, strip_verbatim_prefix};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Debug)]
pub struct SelfUninstallOutcome {
    pub message: String,
    pub exit_delay_ms: u64,
}

/// 若可执行文件位于 macOS 标准 `.app/Contents/MacOS/<bin>` 内，返回外层 `.app` 根目录。
#[cfg(any(target_os = "macos", test))]
pub fn find_macos_app_bundle_root(exe_path: &Path) -> Option<PathBuf> {
    let macos_dir = exe_path.parent()?;
    if macos_dir.file_name().and_then(|n| n.to_str()) != Some("MacOS") {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name().and_then(|n| n.to_str()) != Some("Contents") {
        return None;
    }
    let bundle_root = contents_dir.parent()?;
    if bundle_root
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
    {
        Some(bundle_root.to_path_buf())
    } else {
        None
    }
}

/// 若 Windows 安装目录下存在 Inno Setup 标准卸载程序 `unins000.exe`，返回其路径。
#[cfg(any(target_os = "windows", test))]
pub fn find_windows_uninstaller(exe_path: &Path) -> Option<PathBuf> {
    let candidate = exe_path.parent()?.join("unins000.exe");
    candidate.is_file().then_some(candidate)
}

/// 返回前端展示对应的卸载形态标识：`"windows_installer"` | `"macos_app_bundle"` | `"portable"`。
pub fn detect_uninstall_mode() -> &'static str {
    let Ok(exe) = std::env::current_exe() else {
        return "portable";
    };
    #[cfg(target_os = "macos")]
    {
        if find_macos_app_bundle_root(&exe).is_some() {
            return "macos_app_bundle";
        }
        "portable"
    }
    #[cfg(target_os = "windows")]
    {
        if find_windows_uninstaller(&exe).is_some() {
            return "windows_installer";
        }
        "portable"
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = exe;
        "portable"
    }
}

/// 执行跨平台应用内一键干净卸载。
pub fn perform_self_uninstall(
    remove_user_data: bool,
    paths: &AppPaths,
    state: &BridgeState,
) -> Result<SelfUninstallOutcome, String> {
    let current_exe =
        std::env::current_exe().map_err(|e| format!("无法获取当前程序路径: {e}"))?;
    let clean_exe = strip_verbatim_prefix(&current_exe);

    state.logger.info(
        "uninstall",
        &format!(
            "开始执行应用内干净卸载 (mode={}, remove_user_data={})",
            detect_uninstall_mode(),
            remove_user_data
        ),
    );

    // 立即终止一切扫描、更新与系统监控线程
    state.cancel_all();

    // 1. Windows 标准安装版：静默拉起同目录 Inno Setup 官方卸载程序，随后自动退出释放文件锁
    #[cfg(target_os = "windows")]
    if let Some(uninstaller) = find_windows_uninstaller(&clean_exe) {
        let clean_unins = strip_verbatim_prefix(&uninstaller);
        let mut args = vec!["/SILENT"];
        if remove_user_data {
            args.push("/PURGEDATA");
        }
        if let Err(primary_err) = Command::new(&clean_unins).args(&args).spawn() {
            let full_cmd = format!("\"{}\" {}", clean_unins.display(), args.join(" "));
            mintdisk_platform_win::launch_uninstall_command(&full_cmd).map_err(|fallback_err| {
                format!("启动 Windows 静默卸载程序失败: {primary_err}；回退亦失败: {fallback_err}")
            })?;
        }
        let message = if remove_user_data {
            "已启动静默卸载程序（将同时清除本地配置与日志），MintDisk 即将自动关闭…".to_string()
        } else {
            "已启动静默卸载程序（保留配置与审计日志），MintDisk 即将自动关闭…".to_string()
        };
        return Ok(SelfUninstallOutcome {
            message,
            exit_delay_ms: 220,
        });
    }

    // 2. macOS `.app` 应用包与双端便携版：按用户勾选决定是否移除本地配置与日志目录
    if remove_user_data {
        remove_app_data_safely(&paths.data_dir);
    }

    #[cfg(target_os = "macos")]
    if let Some(bundle_root) = find_macos_app_bundle_root(&clean_exe) {
        use mintdisk_core::PlatformTrash;
        mintdisk_platform_mac::MacTrash
            .move_to_trash(&bundle_root)
            .map_err(|err| {
                format!(
                    "未能自动将 MintDisk.app 移入废纸篓: {err}。请在「应用程序」中手动将 MintDisk 拖入废纸篓。"
                )
            })?;
        return Ok(SelfUninstallOutcome {
            message: "已将 MintDisk.app 安全移入废纸篓，程序即将自动关闭…".to_string(),
            exit_delay_ms: 260,
        });
    }

    // 3. 绿色便携版：打开程序所在文件夹并自动退出，用户可直接删除文件夹
    if let Some(dir) = clean_exe.parent() {
        let _ = open_folder(dir);
    }
    Ok(SelfUninstallOutcome {
        message: "已打开程序所在目录，窗口关闭后直接删除该文件夹即可完成卸载。".to_string(),
        exit_delay_ms: 320,
    })
}

/// 仅清理 MintDisk 自身受控数据目录内的已知条目，遇短暂文件占用宽容跳过不阻断卸载。
fn remove_app_data_safely(data_dir: &Path) {
    if !data_dir.is_dir() {
        return;
    }
    for entry in ["config.json", "config.json.tmp", "logs", "updates"] {
        let p = data_dir.join(entry);
        if p.is_dir() {
            let _ = fs::remove_dir_all(&p);
        } else if p.exists() {
            let _ = fs::remove_file(&p);
        }
    }
    if let Ok(read_dir) = fs::read_dir(data_dir) {
        for item in read_dir.flatten() {
            let p = item.path();
            if p.is_dir() {
                let _ = fs::remove_dir_all(&p);
            } else {
                let _ = fs::remove_file(&p);
            }
        }
    }
    let _ = fs::remove_dir_all(data_dir);
}

fn open_folder(dir: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        Command::new("/usr/bin/open").arg(dir).spawn()?;
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        Command::new("explorer.exe").arg(dir).spawn()?;
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Command::new("xdg-open").arg(dir).spawn()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn finds_windows_uninstaller_only_when_present() {
        let dir = tempdir().expect("tempdir");
        let fake_exe = dir.path().join("mintdisk.exe");
        fs::write(&fake_exe, b"").unwrap();
        assert_eq!(find_windows_uninstaller(&fake_exe), None);

        let fake_unins = dir.path().join("unins000.exe");
        fs::write(&fake_unins, b"").unwrap();
        assert_eq!(find_windows_uninstaller(&fake_exe), Some(fake_unins));
    }

    #[test]
    fn detects_macos_app_bundle_root_strictly() {
        assert_eq!(
            find_macos_app_bundle_root(Path::new("/Applications/MintDisk.app/Contents/MacOS/mintdisk")),
            Some(PathBuf::from("/Applications/MintDisk.app"))
        );
        assert_eq!(
            find_macos_app_bundle_root(Path::new("/Users/demo/target/release/mintdisk")),
            None
        );
        assert_eq!(
            find_macos_app_bundle_root(Path::new("/Applications/MintDisk/Contents/MacOS/mintdisk")),
            None
        );
    }

    #[test]
    fn safely_removes_app_data_dir() {
        let dir = tempdir().expect("tempdir");
        let data = dir.path().join("MintDisk");
        fs::create_dir_all(data.join("logs")).unwrap();
        fs::create_dir_all(data.join("updates")).unwrap();
        fs::write(data.join("config.json"), b"{}").unwrap();
        fs::write(data.join("logs/mintdisk.log"), b"log").unwrap();

        remove_app_data_safely(&data);
        assert!(!data.exists());
    }
}
