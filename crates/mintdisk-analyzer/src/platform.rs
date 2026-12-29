use mintdisk_core::PhysicalSizeInfo;
use std::io;
use std::path::Path;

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
        inspect_fallback(path)
    }
}

/// 判断目录遍历失败是否源于系统隐私/访问权限不足。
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

/// 扫描系统根路径时跳过伪文件系统与重复卷视图，防止死循环与空间翻倍。
pub fn should_skip_virtual_mount(scan_root: &Path, candidate_dir: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        if scan_root == Path::new("/") {
            return candidate_dir == Path::new("/dev")
                || candidate_dir == Path::new("/Volumes")
                || candidate_dir == Path::new("/System/Volumes/Data");
        }
        false
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if scan_root == Path::new("/") {
            return candidate_dir == Path::new("/dev")
                || candidate_dir == Path::new("/proc")
                || candidate_dir == Path::new("/sys");
        }
        false
    }
    #[cfg(not(unix))]
    {
        let _ = (scan_root, candidate_dir);
        false
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn inspect_fallback(path: &Path) -> io::Result<PhysicalSizeInfo> {
    let meta = std::fs::symlink_metadata(path)?;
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
