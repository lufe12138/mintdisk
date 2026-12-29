use mintdisk_core::{
    DiskVolumeInfo, PhysicalSizeInfo, PlatformAppRecord, PlatformTrash, TrashError,
};
use objc2::runtime::AnyObject;
use objc2_foundation::{
    NSData, NSDictionary, NSFileManager, NSPropertyListMutabilityOptions,
    NSPropertyListSerialization, NSString, NSURL,
};
use std::collections::HashSet;
use std::ffi::CString;
use std::fs;
use std::io;
use std::mem::MaybeUninit;
use std::os::macos::fs::MetadataExt as MacMetadataExt;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt as UnixMetadataExt;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// macOS `st_flags` 中的 `SF_DATALESS` 标志（APFS / iCloud 云端占位文件）。
const SF_DATALESS: u32 = 0x4000_0000;

/// macOS 系统设置「完全磁盘访问权限」深链。
pub const FULL_DISK_ACCESS_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles";

/// macOS 原生废纸篓执行器（调用 `NSFileManager::trashItemAtURL`，零弹窗且支持访达「放回原处」）。
#[derive(Clone, Copy, Debug, Default)]
pub struct MacTrash;

impl PlatformTrash for MacTrash {
    fn move_to_trash(&self, path: &Path) -> Result<(), TrashError> {
        let Some(path_str) = path.to_str() else {
            return Err(TrashError::Failed(
                "目标路径包含非 UTF-8 字符，无法构造 macOS 文件 URL".to_string(),
            ));
        };

        let ns_path = NSString::from_str(path_str);
        let url = NSURL::fileURLWithPath(&ns_path);
        let manager = NSFileManager::defaultManager();

        manager
            .trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|ns_err| {
                let code = ns_err.code();
                let desc = ns_err.localizedDescription().to_string();
                match code {
                    // NSFileNoSuchFileError (4) / NSFileReadNoSuchFileError (260)
                    4 | 260 => TrashError::NotFound(desc),
                    // NSFileReadNoPermissionError (257) / NSFileWriteNoPermissionError (513)
                    257 | 513 => TrashError::PermissionDenied(desc),
                    // NSFeatureUnsupportedError (3328): 卷不支持废纸篓
                    3328 => TrashError::UnsupportedRecycleBin(desc),
                    _ => TrashError::Failed(format!("NSError({code}): {desc}")),
                }
            })
    }
}

/// 读取文件物理磁盘占用与云端占位状态（严格不跟随符号链接，不触发 iCloud 回拉下载）。
pub fn inspect_file_metadata(path: &Path) -> io::Result<PhysicalSizeInfo> {
    let meta = fs::symlink_metadata(path)?;
    let is_symlink = meta.file_type().is_symlink();
    let logical_bytes = meta.st_size();
    let physical_bytes = meta.st_blocks().saturating_mul(512);
    let flags = meta.st_flags();
    let is_cloud_placeholder = (flags & SF_DATALESS) != 0;

    Ok(PhysicalSizeInfo {
        logical_bytes,
        physical_bytes: if is_cloud_placeholder {
            0
        } else {
            physical_bytes
        },
        is_cloud_placeholder,
        is_symlink_or_reparse: is_symlink,
        device_id: Some(meta.dev()),
        inode: Some(meta.ino()),
        link_count: meta.nlink(),
    })
}

/// 判断 IO 错误是否由 macOS 隐私权限（完全磁盘访问权限 FDA）受限引发。
pub fn is_full_disk_access_denied(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::PermissionDenied {
        return true;
    }
    matches!(err.raw_os_error(), Some(libc::EPERM) | Some(libc::EACCES))
}

/// 查询指定路径所在磁盘卷的只读容量信息（调用 `statvfs`，不触发云盘下载）。
pub fn query_disk_volume(path: &Path) -> Option<DiskVolumeInfo> {
    let mut probe = path;
    while !probe.exists() {
        probe = probe.parent()?;
    }

    let c_path = CString::new(probe.as_os_str().as_bytes()).ok()?;
    let mut stat = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: c_path 为合法 NUL 结尾路径，stat 指向有效未初始化 statvfs 结构。
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), stat.as_mut_ptr()) };
    if rc != 0 {
        return None;
    }
    // SAFETY: statvfs 返回 0 时结构体已完全初始化。
    let stat = unsafe { stat.assume_init() };
    let block_size = if stat.f_frsize > 0 {
        stat.f_frsize
    } else {
        stat.f_bsize
    };
    let total_bytes = u64::from(stat.f_blocks).saturating_mul(block_size);
    let available_bytes = u64::from(stat.f_bavail).saturating_mul(block_size);
    let used_bytes = total_bytes.saturating_sub(available_bytes);

    let is_system = probe == Path::new("/") || !probe.starts_with("/Volumes");
    let name = if probe == Path::new("/") {
        detect_mac_root_volume_name()
    } else {
        probe
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| probe.display().to_string())
    };

    Some(DiskVolumeInfo {
        name,
        mount_point: probe.to_path_buf(),
        total_bytes,
        available_bytes,
        used_bytes,
        is_system,
    })
}

/// 枚举当前 Mac 的主磁盘与 `/Volumes` 下已挂载本地卷（只读、按设备号去重）。
pub fn list_local_volumes() -> Vec<DiskVolumeInfo> {
    let mut volumes = Vec::new();
    let mut seen_devs = HashSet::new();

    if let Ok(root_meta) = fs::symlink_metadata("/") {
        seen_devs.insert(root_meta.dev());
    }
    if let Some(root_vol) = query_disk_volume(Path::new("/")) {
        volumes.push(root_vol);
    }

    if let Ok(entries) = fs::read_dir("/Volumes") {
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_dir() {
                continue;
            }
            if !seen_devs.insert(meta.dev()) {
                continue;
            }
            if let Some(mut vol) = query_disk_volume(&path)
                && vol.total_bytes > 0
            {
                vol.is_system = false;
                vol.mount_point = path;
                volumes.push(vol);
            }
        }
    }

    volumes
}

fn detect_mac_root_volume_name() -> String {
    if let Ok(entries) = fs::read_dir("/Volumes") {
        for entry in entries.flatten() {
            let path = entry.path();
            if let Ok(target) = fs::read_link(&path)
                && target == Path::new("/")
                && let Some(name) = path.file_name()
            {
                let label = name.to_string_lossy().into_owned();
                if !label.is_empty() {
                    return label;
                }
            }
        }
    }
    "Macintosh HD".to_string()
}

/// 枚举 macOS `/Applications` 与 `~/Applications` 中已安装的第三方 `.app` 应用（严格只读、不跟随符号链接、绝不碰 `/System/Applications`）。
pub fn discover_installed_apps() -> Vec<PlatformAppRecord> {
    let mut roots: Vec<(PathBuf, bool)> = vec![(PathBuf::from("/Applications"), false)];
    if let Some(home) = dirs::home_dir() {
        let user_apps = home.join("Applications");
        if user_apps.is_dir() {
            roots.push((user_apps, true));
        }
    }

    let mut apps = Vec::new();
    let mut seen_paths: HashSet<PathBuf> = HashSet::new();

    for (root, is_user_scope) in roots {
        scan_apps_dir(&root, is_user_scope, 0, &mut seen_paths, &mut apps);
    }

    apps
}

fn scan_apps_dir(
    dir: &Path,
    is_user_scope: bool,
    depth: usize,
    seen: &mut HashSet<PathBuf>,
    out: &mut Vec<PlatformAppRecord>,
) {
    if depth > 1 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() || !ft.is_dir() {
            continue;
        }
        let path = entry.path();
        let file_name = entry.file_name().to_string_lossy().into_owned();
        if file_name.starts_with('.') {
            continue;
        }

        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        {
            if !seen.insert(path.clone()) {
                continue;
            }
            if let Some(record) = read_app_bundle_record(&path, is_user_scope) {
                out.push(record);
            }
        } else if depth == 0 && !file_name.eq_ignore_ascii_case("Utilities") {
            // 支持 `/Applications/Setapp`、`/Applications/JetBrains` 等一层子目录内的 `.app`
            scan_apps_dir(&path, is_user_scope, depth + 1, seen, out);
        }
    }
}

fn read_app_bundle_record(app_path: &Path, is_user_scope: bool) -> Option<PlatformAppRecord> {
    let fallback_name = app_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())?;

    let plist_path = app_path.join("Contents").join("Info.plist");
    let plist_info = read_info_plist(&plist_path);

    let name = plist_info
        .as_ref()
        .and_then(|p| p.display_name.clone().or_else(|| p.bundle_name.clone()))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_name);

    let bundle_id = plist_info.as_ref().and_then(|p| p.bundle_id.clone());
    // 跳过 Apple 原生内置组件（例如 Safari / Xcode 之外的系统核心包）与 MintDisk 自身
    if bundle_id
        .as_deref()
        .is_some_and(|bid| bid.starts_with("com.apple.") && !is_user_scope)
    {
        return None;
    }

    let version = plist_info
        .as_ref()
        .and_then(|p| p.short_version.clone().or_else(|| p.bundle_version.clone()));

    let modified_epoch_secs = fs::symlink_metadata(app_path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64);

    let id = bundle_id
        .clone()
        .unwrap_or_else(|| app_path.display().to_string());

    Some(PlatformAppRecord {
        id,
        name,
        version,
        publisher: bundle_id
            .as_deref()
            .and_then(extract_publisher_from_bundle_id),
        bundle_id,
        install_path: Some(app_path.to_path_buf()),
        uninstall_command: None,
        estimated_bytes: 0,
        modified_epoch_secs,
        is_user_scope,
    })
}

struct PlistMetadata {
    display_name: Option<String>,
    bundle_name: Option<String>,
    bundle_id: Option<String>,
    short_version: Option<String>,
    bundle_version: Option<String>,
}

fn read_info_plist(plist_path: &Path) -> Option<PlistMetadata> {
    let bytes = fs::read(plist_path).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let data = NSData::with_bytes(&bytes);
    // SAFETY: `format` 传入空指针符合 Foundation 文档要求，`data` 为有效 NSData。
    let obj = unsafe {
        NSPropertyListSerialization::propertyListWithData_options_format_error(
            &data,
            NSPropertyListMutabilityOptions::Immutable,
            std::ptr::null_mut(),
        )
    }
    .ok()?;

    let dict = obj.downcast::<NSDictionary<AnyObject, AnyObject>>().ok()?;

    let get_str = |key: &str| -> Option<String> {
        let ns_key = NSString::from_str(key);
        let key_obj: &AnyObject = &ns_key;
        let val = dict.objectForKey(key_obj)?;
        let ns_str = val.downcast::<NSString>().ok()?;
        let s = ns_str.to_string().trim().to_string();
        if s.is_empty() { None } else { Some(s) }
    };

    Some(PlistMetadata {
        display_name: get_str("CFBundleDisplayName"),
        bundle_name: get_str("CFBundleName"),
        bundle_id: get_str("CFBundleIdentifier"),
        short_version: get_str("CFBundleShortVersionString"),
        bundle_version: get_str("CFBundleVersion"),
    })
}

fn extract_publisher_from_bundle_id(bundle_id: &str) -> Option<String> {
    let mut parts = bundle_id.split('.');
    let first = parts.next()?;
    let second = parts.next()?;
    if matches!(first.to_ascii_lowercase().as_str(), "com" | "org" | "net" | "io" | "app" | "cn" | "dev")
        && second.len() >= 2
    {
        let mut chars = second.chars();
        let cap = chars.next()?.to_ascii_uppercase().to_string() + chars.as_str();
        Some(cap)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use tempfile::tempdir;

    #[test]
    fn query_disk_volume_returns_valid_root_capacity() {
        let vol = query_disk_volume(Path::new("/")).expect("root volume info");
        assert!(vol.total_bytes > 0);
        assert!(vol.used_bytes <= vol.total_bytes);
        assert!(vol.is_system);
    }

    #[test]
    fn inspect_file_metadata_reports_physical_bytes_and_symlink_flag() {
        let dir = tempdir().expect("tempdir");
        let file = dir.path().join("sample.bin");
        fs::write(&file, vec![0xAB; 8192]).expect("write file");

        let info = inspect_file_metadata(&file).expect("inspect file");
        assert_eq!(info.logical_bytes, 8192);
        assert!(!info.is_symlink_or_reparse);
        assert!(!info.is_cloud_placeholder);
        assert!(info.device_id.is_some());
        assert!(info.inode.is_some());

        let link = dir.path().join("link.bin");
        symlink(&file, &link).expect("create symlink");
        let link_info = inspect_file_metadata(&link).expect("inspect symlink");
        assert!(link_info.is_symlink_or_reparse);
    }

    #[test]
    fn inspect_file_metadata_tracks_same_inode_for_hardlinks() {
        let dir = tempdir().expect("tempdir");
        let original = dir.path().join("orig.bin");
        let hard = dir.path().join("hard.bin");
        fs::write(&original, vec![1u8; 4096]).expect("write original");
        fs::hard_link(&original, &hard).expect("create hardlink");

        let info_a = inspect_file_metadata(&original).expect("inspect orig");
        let info_b = inspect_file_metadata(&hard).expect("inspect hard");
        assert_eq!(info_a.device_id, info_b.device_id);
        assert_eq!(info_a.inode, info_b.inode);
    }
}
