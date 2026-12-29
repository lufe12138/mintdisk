use mintdisk_core::{PhysicalSizeInfo, PlatformTrash, TrashError};
use objc2_foundation::{NSFileManager, NSString, NSURL};
use std::fs;
use std::io;
use std::os::macos::fs::MetadataExt as MacMetadataExt;
use std::os::unix::fs::MetadataExt as UnixMetadataExt;
use std::path::Path;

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use tempfile::tempdir;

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
