use crate::model::{
    DEFAULT_MANIFEST_URL, DownloadProgress, DownloadedInstaller, MAX_INSTALLER_BYTES,
    ReleaseManifest, ReleaseTargetAsset, UpdateCheckResult, UpdateError, UpdateStatus,
    current_target_key,
};
use crate::security::{
    encode_hex_lower, is_newer_version, sanitize_installer_filename, validate_https_release_url,
    validate_sha256_hex, verify_file_sha256,
};
use mintdisk_core::{ScanCancelToken, strip_verbatim_prefix};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use std::process::Command;
use std::time::Duration;
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

const CHECK_TIMEOUT_SECS: u64 = 15;
const DOWNLOAD_TIMEOUT_SECS: u64 = 300;

/// 构建符合 `AGENTS.md` 安全红线的 HTTP 客户端：
/// 强制 HTTPS + `TlsProvider::NativeTls` + `RootCerts::PlatformVerifier` + 系统代理（含 Windows 注册表代理）。
pub fn build_secure_agent(timeout: Duration, user_agent: &str) -> Agent {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(RootCerts::PlatformVerifier)
        .build();

    let config = Agent::config_builder()
        .https_only(true)
        .tls_config(tls)
        .user_agent(user_agent)
        .timeout_global(Some(timeout))
        .max_redirects(5)
        .build();

    config.into()
}

/// 按需请求官方 `latest.json` 清单并解析当前平台可用更新（严格只读、不下载安装包）。
pub fn check_for_updates(
    current_version: &str,
    manifest_url_override: Option<&str>,
) -> Result<UpdateCheckResult, UpdateError> {
    let url = manifest_url_override.unwrap_or(DEFAULT_MANIFEST_URL);
    validate_https_release_url(url)?;

    let user_agent = format!("MintDisk/{current_version}");
    let agent = build_secure_agent(Duration::from_secs(CHECK_TIMEOUT_SECS), &user_agent);

    let mut resp = match agent.get(url).call() {
        Ok(r) => r,
        Err(ureq::Error::StatusCode(404)) => {
            return Ok(UpdateCheckResult {
                status: UpdateStatus::NoReleasePublished,
                current_version: current_version.to_string(),
                latest_version: None,
                published_at: None,
                release_url: None,
                notes: None,
                target_key: current_target_key().to_string(),
                asset: None,
            });
        }
        Err(err) => return Err(UpdateError::Network(err.to_string())),
    };

    let manifest: ReleaseManifest = resp
        .body_mut()
        .read_json()
        .map_err(|e| UpdateError::InvalidManifest(e.to_string()))?;

    evaluate_manifest(current_version, &manifest, current_target_key())
}

/// 纯函数评估远程更新清单：校验版本、地址安全与 SHA-256 格式（便于离线精准单测）。
pub fn evaluate_manifest(
    current_version: &str,
    manifest: &ReleaseManifest,
    target_key: &str,
) -> Result<UpdateCheckResult, UpdateError> {
    if let Some(release_url) = manifest.release_url.as_deref() {
        validate_https_release_url(release_url)?;
    }

    let newer = is_newer_version(current_version, &manifest.version)?;
    if !newer {
        return Ok(UpdateCheckResult {
            status: UpdateStatus::UpToDate,
            current_version: current_version.to_string(),
            latest_version: Some(manifest.version.clone()),
            published_at: manifest.published_at.clone(),
            release_url: manifest.release_url.clone(),
            notes: Some(manifest.notes.clone()),
            target_key: target_key.to_string(),
            asset: None,
        });
    }

    let Some(asset) = manifest.targets.get(target_key).cloned() else {
        return Ok(UpdateCheckResult {
            status: UpdateStatus::UnsupportedTarget,
            current_version: current_version.to_string(),
            latest_version: Some(manifest.version.clone()),
            published_at: manifest.published_at.clone(),
            release_url: manifest.release_url.clone(),
            notes: Some(manifest.notes.clone()),
            target_key: target_key.to_string(),
            asset: None,
        });
    };

    validate_https_release_url(&asset.url)?;
    validate_sha256_hex(&asset.sha256)?;
    sanitize_installer_filename(&asset.filename)?;

    Ok(UpdateCheckResult {
        status: UpdateStatus::Available,
        current_version: current_version.to_string(),
        latest_version: Some(manifest.version.clone()),
        published_at: manifest.published_at.clone(),
        release_url: manifest.release_url.clone(),
        notes: Some(manifest.notes.clone()),
        target_key: target_key.to_string(),
        asset: Some(asset),
    })
}

/// 流式下载安装包到 `updates_dir` 并强制完成 SHA-256 校验；
/// 任何取消、超限或摘要不匹配均立刻删除临时 `.part` 文件，绝不保留未验签文件。
pub fn download_and_verify(
    current_version: &str,
    asset: &ReleaseTargetAsset,
    updates_dir: &Path,
    cancel: Option<&ScanCancelToken>,
    on_progress: Option<&(dyn Fn(DownloadProgress) + Send + Sync)>,
) -> Result<DownloadedInstaller, UpdateError> {
    validate_https_release_url(&asset.url)?;
    let expected_sha = validate_sha256_hex(&asset.sha256)?;
    let safe_name = sanitize_installer_filename(&asset.filename)?;
    if asset.size_bytes > MAX_INSTALLER_BYTES {
        return Err(UpdateError::SizeLimitExceeded);
    }

    fs::create_dir_all(updates_dir)?;
    let final_path = updates_dir.join(&safe_name);

    // 若本地已有同名完整安装包且 SHA-256 复核通过，直接复用避免重复下载
    if final_path.is_file()
        && let Ok(verified) = verify_file_sha256(&final_path, &expected_sha)
    {
        let size_bytes = fs::metadata(&final_path)?.len();
        if let Some(cb) = on_progress {
            cb(DownloadProgress {
                downloaded_bytes: size_bytes,
                total_bytes: Some(size_bytes),
            });
        }
        return Ok(DownloadedInstaller {
            path: final_path,
            sha256: verified,
            size_bytes,
        });
    }

    let part_path = updates_dir.join(format!("{safe_name}.part"));
    let _ = fs::remove_file(&part_path);

    let user_agent = format!("MintDisk/{current_version}");
    let agent = build_secure_agent(Duration::from_secs(DOWNLOAD_TIMEOUT_SECS), &user_agent);
    let mut resp = agent
        .get(&asset.url)
        .call()
        .map_err(|e| UpdateError::Network(e.to_string()))?;

    let content_len = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .or_else(|| (asset.size_bytes > 0).then_some(asset.size_bytes));

    if let Some(len) = content_len
        && len > MAX_INSTALLER_BYTES
    {
        return Err(UpdateError::SizeLimitExceeded);
    }

    let mut file = File::create(&part_path)?;
    let mut reader = resp.body_mut().as_reader();
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut downloaded = 0u64;
    let mut last_reported = 0u64;

    let download_result: Result<(), UpdateError> = (|| {
        loop {
            if cancel.is_some_and(ScanCancelToken::is_cancelled) {
                return Err(UpdateError::Cancelled);
            }
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            downloaded = downloaded.saturating_add(n as u64);
            if downloaded > MAX_INSTALLER_BYTES {
                return Err(UpdateError::SizeLimitExceeded);
            }
            file.write_all(&buf[..n])?;
            hasher.update(&buf[..n]);
            if let Some(cb) = on_progress
                && (downloaded.saturating_sub(last_reported) >= 128 * 1024
                    || content_len.is_some_and(|t| downloaded >= t))
            {
                last_reported = downloaded;
                cb(DownloadProgress {
                    downloaded_bytes: downloaded,
                    total_bytes: content_len,
                });
            }
        }
        file.flush()?;
        Ok(())
    })();

    drop(file);
    if let Err(err) = download_result {
        let _ = fs::remove_file(&part_path);
        return Err(err);
    }

    let actual_sha = encode_hex_lower(&hasher.finalize());
    if actual_sha != expected_sha {
        let _ = fs::remove_file(&part_path);
        return Err(UpdateError::ChecksumMismatch {
            expected: expected_sha,
            actual: actual_sha,
        });
    }

    #[cfg(windows)]
    if final_path.exists() {
        let _ = fs::remove_file(&final_path);
    }
    fs::rename(&part_path, &final_path)?;

    if let Some(cb) = on_progress {
        cb(DownloadProgress {
            downloaded_bytes: downloaded,
            total_bytes: Some(downloaded),
        });
    }

    Ok(DownloadedInstaller {
        path: final_path,
        sha256: actual_sha,
        size_bytes: downloaded,
    })
}

/// 检测当前程序是否以标准安装形态运行（Windows Inno Setup 安装版，或 macOS `.app` 应用包）。
pub fn detect_is_installed_mode() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    detect_is_installed_mode_for_exe(&exe)
}

pub(crate) fn detect_is_installed_mode_for_exe(exe: &Path) -> bool {
    let Some(dir) = exe.parent() else {
        return false;
    };
    #[cfg(target_os = "macos")]
    {
        if dir.file_name().and_then(|n| n.to_str()) == Some("MacOS")
            && dir.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str())
                == Some("Contents")
            && dir
                .parent()
                .and_then(|p| p.parent())
                .and_then(|p| p.extension())
                .and_then(|e| e.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        {
            return true;
        }
    }
    if dir.join("unins000.exe").is_file() {
        return true;
    }
    let lowered = exe.to_string_lossy().to_ascii_lowercase();
    lowered.contains(r"\programs\mintdisk\") || lowered.contains("/programs/mintdisk/")
}

/// 打开已校验通过的本地安装包（仅允许拉起位于 `updates_dir` 内的 `.dmg` / `.zip` / `.exe`）。
///
/// - **Windows**：
///   - 先剥离 `fs::canonicalize` 产出的 `\\?\` 扩展路径前缀（修复 Win32 `ERROR_NOT_SUPPORTED / 不支持该请求`）；
///   - `silent = true` 时传入 `/SP- /SILENT /CLOSEAPPLICATIONS /NORESTART` 执行无感覆盖升级并在完成后自动重开主界面；
///   - `silent = false` 时传入 `/SP- /CLOSEAPPLICATIONS` 打开安装向导；
///   - 若遇权限提升需求（如旧版装在 `Program Files`），自动回退到原生 `ShellExecuteW` 拉起 UAC。
/// - **macOS**：通过 `/usr/bin/open` 挂载并打开已校验的 `.dmg` 镜像。
pub fn launch_downloaded_installer(
    path: &Path,
    updates_dir: &Path,
    silent: bool,
) -> Result<(), UpdateError> {
    if !path.is_file() {
        return Err(UpdateError::LaunchFailed("安装包文件不存在或已被移除".to_string()));
    }
    let canon_dir = fs::canonicalize(updates_dir)?;
    let canon_file = fs::canonicalize(path)?;
    if !canon_file.starts_with(&canon_dir) {
        return Err(UpdateError::LaunchFailed(
            "安全拒绝：安装包路径超出受控更新目录".to_string(),
        ));
    }

    // 关键修复：Windows 下 canonicalize 返回 `\\?\C:\...`，直接传给 CreateProcessW 会报「不支持该请求 (os error 50)」
    let exec_path = strip_verbatim_prefix(&canon_file);

    let ext = exec_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    #[cfg(target_os = "macos")]
    {
        let _ = silent;
        if ext != "dmg" && ext != "zip" {
            return Err(UpdateError::LaunchFailed(format!(
                "macOS 仅支持打开 .dmg 或 .zip 安装包，收到: .{ext}"
            )));
        }
        Command::new("/usr/bin/open")
            .arg(&exec_path)
            .spawn()
            .map_err(|e| UpdateError::LaunchFailed(e.to_string()))?;
        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        if ext != "exe" {
            return Err(UpdateError::LaunchFailed(format!(
                "Windows 仅支持启动官方 .exe 安装程序，收到: .{ext}"
            )));
        }
        let args: &[&str] = if silent {
            &["/SP-", "/SILENT", "/CLOSEAPPLICATIONS", "/NORESTART"]
        } else {
            &["/SP-", "/CLOSEAPPLICATIONS"]
        };

        match Command::new(&exec_path).args(args).spawn() {
            Ok(_) => Ok(()),
            Err(primary_err) => {
                // 回退到 Win32 ShellExecuteW（自动兼容 UAC 提权或外壳关联策略）
                shell_execute_windows_installer(&exec_path, &args.join(" ")).map_err(|shell_err| {
                    UpdateError::LaunchFailed(format!("{primary_err}；ShellExecuteW 回退亦失败: {shell_err}"))
                })
            }
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (ext, silent, exec_path);
        Err(UpdateError::LaunchFailed(
            "当前平台暂不支持自动打开安装包，请手动前往更新目录安装".to_string(),
        ))
    }
}

#[cfg(target_os = "windows")]
fn shell_execute_windows_installer(exe_path: &Path, params: &str) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows_core::PCWSTR;

    fn to_wide_nul(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    let wide_verb = to_wide_nul(std::ffi::OsStr::new("open"));
    let wide_exe = to_wide_nul(exe_path.as_os_str());
    let wide_params = if params.is_empty() {
        None
    } else {
        Some(to_wide_nul(std::ffi::OsStr::new(params)))
    };

    // SAFETY: 所有宽字符串均以 NUL 结尾，在 ShellExecuteW 调用期间保持有效。
    let hinst = unsafe {
        ShellExecuteW(
            None,
            PCWSTR::from_raw(wide_verb.as_ptr()),
            PCWSTR::from_raw(wide_exe.as_ptr()),
            wide_params
                .as_ref()
                .map_or(PCWSTR::null(), |v| PCWSTR::from_raw(v.as_ptr())),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (hinst.0 as isize) <= 32 {
        Err(format!("返回码 {}", hinst.0 as isize))
    } else {
        Ok(())
    }
}
