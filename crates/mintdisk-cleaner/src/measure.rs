use mintdisk_core::{PhysicalSizeInfo, ScanCancelToken};
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::Path;
use std::time::{Duration, SystemTime};

/// 跨平台只读元数据探测：严格不跟随符号链接/重解析点，绝不触发云端占位文件回拉下载。
pub fn inspect_metadata(path: &Path) -> io::Result<PhysicalSizeInfo> {
    #[cfg(target_os = "macos")]
    {
        mintdisk_platform_mac::inspect_file_metadata(path)
    }
    #[cfg(target_os = "windows")]
    {
        mintdisk_platform_win::inspect_file_metadata(path)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let meta = fs::symlink_metadata(path)?;
        let is_symlink = meta.file_type().is_symlink();
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Ok(PhysicalSizeInfo {
                logical_bytes: meta.len(),
                physical_bytes: meta.blocks().saturating_mul(512),
                is_cloud_placeholder: false,
                is_symlink_or_reparse: is_symlink,
                device_id: Some(meta.dev()),
                inode: Some(meta.ino()),
                link_count: meta.nlink(),
            })
        }
        #[cfg(not(unix))]
        {
            Ok(PhysicalSizeInfo {
                logical_bytes: meta.len(),
                physical_bytes: meta.len(),
                is_cloud_placeholder: false,
                is_symlink_or_reparse: is_symlink,
                device_id: None,
                inode: None,
                link_count: 1,
            })
        }
    }
}

pub fn is_permission_denied(err: &io::Error) -> bool {
    #[cfg(target_os = "macos")]
    {
        mintdisk_platform_mac::is_full_disk_access_denied(err)
    }
    #[cfg(not(target_os = "macos"))]
    {
        err.kind() == io::ErrorKind::PermissionDenied
    }
}

/// 统计文件或目录树的真实本地物理占用字节数（绝不跟随符号链接/重解析点、绝不回拉云端文件、去重硬链接）。
/// 返回 `(physical_bytes, access_denied_count)`。
pub fn measure_path_physical_bytes(
    root: &Path,
    cancel: Option<&ScanCancelToken>,
) -> (u64, u64) {
    let Ok(root_meta) = fs::symlink_metadata(root) else {
        return (0, 0);
    };
    let Ok(root_info) = inspect_metadata(root) else {
        return (0, 0);
    };
    if root_info.is_symlink_or_reparse || root_info.is_cloud_placeholder {
        return (0, 0);
    }
    if !root_meta.is_dir() {
        return (root_info.physical_bytes, 0);
    }

    let root_dev = root_info.device_id;
    let mut total_bytes = 0u64;
    let mut access_denied = 0u64;
    let mut seen_hardlinks: HashSet<(u64, u64)> = HashSet::new();
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        if is_cancelled(cancel) {
            break;
        }
        let entries = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(err) => {
                if is_permission_denied(&err) {
                    access_denied += 1;
                }
                continue;
            }
        };

        for (idx, entry_res) in entries.enumerate() {
            if (idx & 63) == 0 && is_cancelled(cancel) {
                break;
            }
            let entry = match entry_res {
                Ok(e) => e,
                Err(err) => {
                    if is_permission_denied(&err) {
                        access_denied += 1;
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

            let path = entry.path();
            let info = match inspect_metadata(&path) {
                Ok(i) => i,
                Err(err) => {
                    if is_permission_denied(&err) {
                        access_denied += 1;
                    }
                    continue;
                }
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
                stack.push(path);
            } else {
                if info.link_count > 1
                    && let (Some(dev), Some(ino)) = (info.device_id, info.inode)
                    && !seen_hardlinks.insert((dev, ino))
                {
                    continue;
                }
                total_bytes = total_bytes.saturating_add(info.physical_bytes);
            }
        }
    }

    (total_bytes, access_denied)
}

/// 计算指定时间距今的天数（若时间戳在未来则归 0）。
pub fn days_since(time: SystemTime, now: SystemTime) -> u64 {
    now.duration_since(time)
        .unwrap_or(Duration::ZERO)
        .as_secs()
        / 86_400
}

pub fn is_cancelled(cancel: Option<&ScanCancelToken>) -> bool {
    cancel.is_some_and(ScanCancelToken::is_cancelled)
}
