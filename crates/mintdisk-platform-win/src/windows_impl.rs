use mintdisk_core::{DiskVolumeInfo, PhysicalSizeInfo, PlatformTrash, TrashError};
use std::fs;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Foundation::{
    E_ABORT, E_ACCESSDENIED, ERROR_SHARING_VIOLATION, RPC_E_CHANGED_MODE, S_FALSE, S_OK,
};
use windows::Win32::Storage::FileSystem::{
    GetCompressedFileSizeW, GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives,
    GetVolumeInformationW, INVALID_FILE_SIZE,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
    CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Console::{FreeConsole, GetConsoleProcessList};
use windows::Win32::UI::Shell::{
    FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING,
    FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FileOperation, IFileOperation,
    IFileOperationProgressSink, IFileOperationProgressSink_Impl, IShellItem,
    SHCreateItemFromParsingName, TSF_DELETE_RECYCLE_IF_POSSIBLE,
};
use windows_core::{HRESULT, PCWSTR, Ref, implement};

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
const FILE_ATTRIBUTE_OFFLINE: u32 = 0x1000;
const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;

/// Windows 原生回收站执行器（基于 Win32 `IFileOperation`）。
/// 通过 `IFileOperationProgressSink::PreDeleteItem` 强制拦截任何可能退化为永久删除的情况。
#[derive(Clone, Copy, Debug, Default)]
pub struct WinTrash;

impl PlatformTrash for WinTrash {
    fn move_to_trash(&self, path: &Path) -> Result<(), TrashError> {
        let owned = path.to_path_buf();
        match move_to_trash_in_current_sta(&owned) {
            Err(InternalTrashError::WrongComMode) => std::thread::spawn(move || {
                move_to_trash_in_current_sta(&owned).map_err(InternalTrashError::into_public)
            })
            .join()
            .unwrap_or_else(|_| {
                Err(TrashError::Failed(
                    "Windows STA 回收站线程意外终止".to_string(),
                ))
            }),
            other => other.map_err(InternalTrashError::into_public),
        }
    }
}

enum InternalTrashError {
    WrongComMode,
    Public(TrashError),
}

impl InternalTrashError {
    fn into_public(self) -> TrashError {
        match self {
            Self::WrongComMode => {
                TrashError::Failed("COM 线程模型不兼容（需要 STA）".to_string())
            }
            Self::Public(err) => err,
        }
    }
}

struct ComStaGuard {
    should_uninit: bool,
}

impl Drop for ComStaGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: 仅当本线程由当前守卫成功调用 CoInitializeEx 时配对反初始化。
            unsafe {
                CoUninitialize();
            }
        }
    }
}

#[implement(IFileOperationProgressSink)]
struct RecycleOnlySink {
    blocked_permanent: Arc<AtomicBool>,
}

impl IFileOperationProgressSink_Impl for RecycleOnlySink_Impl {
    fn StartOperations(&self) -> windows_core::Result<()> {
        Ok(())
    }

    fn FinishOperations(&self, _hrresult: HRESULT) -> windows_core::Result<()> {
        Ok(())
    }

    fn PreRenameItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
    ) -> windows_core::Result<()> {
        Ok(())
    }

    fn PostRenameItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
        _hrrename: HRESULT,
        _psinewlycreated: Ref<'_, IShellItem>,
    ) -> windows_core::Result<()> {
        Ok(())
    }

    fn PreMoveItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        _psidestinationfolder: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
    ) -> windows_core::Result<()> {
        Ok(())
    }

    fn PostMoveItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        _psidestinationfolder: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
        _hrmove: HRESULT,
        _psinewlycreated: Ref<'_, IShellItem>,
    ) -> windows_core::Result<()> {
        Ok(())
    }

    fn PreCopyItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        _psidestinationfolder: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
    ) -> windows_core::Result<()> {
        Ok(())
    }

    fn PostCopyItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        _psidestinationfolder: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
        _hrcopy: HRESULT,
        _psinewlycreated: Ref<'_, IShellItem>,
    ) -> windows_core::Result<()> {
        Ok(())
    }

    fn PreDeleteItem(
        &self,
        dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
    ) -> windows_core::Result<()> {
        let recycle_flag = TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32;
        if (dwflags & recycle_flag) == 0 {
            // 严禁在回收站不可用/网络盘/超容量时静默降级为永久删除
            self.blocked_permanent.store(true, Ordering::Release);
            return Err(windows_core::Error::from(E_ABORT));
        }
        Ok(())
    }

    fn PostDeleteItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        _hrdelete: HRESULT,
        _psinewlycreated: Ref<'_, IShellItem>,
    ) -> windows_core::Result<()> {
        Ok(())
    }

    fn PreNewItem(
        &self,
        _dwflags: u32,
        _psidestinationfolder: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
    ) -> windows_core::Result<()> {
        Ok(())
    }

    fn PostNewItem(
        &self,
        _dwflags: u32,
        _psidestinationfolder: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
        _psztemplatename: &PCWSTR,
        _dwfileattributes: u32,
        _hrnew: HRESULT,
        _psinewitem: Ref<'_, IShellItem>,
    ) -> windows_core::Result<()> {
        Ok(())
    }

    fn UpdateProgress(&self, _iworktotal: u32, _iworksofar: u32) -> windows_core::Result<()> {
        Ok(())
    }

    fn ResetTimer(&self) -> windows_core::Result<()> {
        Ok(())
    }

    fn PauseTimer(&self) -> windows_core::Result<()> {
        Ok(())
    }

    fn ResumeTimer(&self) -> windows_core::Result<()> {
        Ok(())
    }
}

fn move_to_trash_in_current_sta(path: &Path) -> Result<(), InternalTrashError> {
    // SAFETY: 标准 COM STA 初始化；返回值显式区分 S_OK / S_FALSE / RPC_E_CHANGED_MODE。
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    if hr == RPC_E_CHANGED_MODE {
        return Err(InternalTrashError::WrongComMode);
    }
    if hr != S_OK && hr != S_FALSE {
        return Err(InternalTrashError::Public(TrashError::Failed(format!(
            "COM 初始化失败: {hr:?}"
        ))));
    }
    let _com_guard = ComStaGuard {
        should_uninit: true,
    };

    let wide_path = encode_shell_path(path);
    let blocked_permanent = Arc::new(AtomicBool::new(false));
    let sink: IFileOperationProgressSink = RecycleOnlySink {
        blocked_permanent: Arc::clone(&blocked_permanent),
    }
    .into();

    // SAFETY: COM 已以 STA 初始化，wide_path 以 NUL 结尾，所有 COM 对象遵循 RAII 释放。
    unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)
            .map_err(|e| InternalTrashError::Public(map_win_error(e)))?;

        let flags = FOFX_RECYCLEONDELETE
            | FOF_ALLOWUNDO
            | FOF_SILENT
            | FOF_NOERRORUI
            | FOF_NOCONFIRMATION
            | FOF_WANTNUKEWARNING
            | FOFX_EARLYFAILURE;
        op.SetOperationFlags(flags)
            .map_err(|e| InternalTrashError::Public(map_win_error(e)))?;

        let item: IShellItem =
            SHCreateItemFromParsingName(PCWSTR::from_raw(wide_path.as_ptr()), None)
                .map_err(|e| InternalTrashError::Public(map_win_error(e)))?;

        op.DeleteItem(&item, &sink)
            .map_err(|e| InternalTrashError::Public(map_win_error(e)))?;

        let perform_result = op.PerformOperations();
        if blocked_permanent.load(Ordering::Acquire) {
            return Err(InternalTrashError::Public(
                TrashError::UnsupportedRecycleBin(path.display().to_string()),
            ));
        }
        perform_result.map_err(|e| InternalTrashError::Public(map_win_error(e)))?;

        if op
            .GetAnyOperationsAborted()
            .map_err(|e| InternalTrashError::Public(map_win_error(e)))?
            .as_bool()
        {
            return Err(InternalTrashError::Public(TrashError::Failed(
                "Windows Shell 中止了移入回收站操作".to_string(),
            )));
        }
    }

    Ok(())
}

fn encode_shell_path(path: &Path) -> Vec<u16> {
    let raw = path.as_os_str().to_string_lossy();
    let cleaned = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(local) = raw.strip_prefix(r"\\?\") {
        if local.len() < 260 {
            local.to_string()
        } else {
            raw.into_owned()
        }
    } else {
        raw.into_owned()
    };

    let mut wide: Vec<u16> = std::ffi::OsStr::new(&cleaned).encode_wide().collect();
    wide.push(0);
    wide
}

fn map_win_error(err: windows_core::Error) -> TrashError {
    let code = err.code();
    if code == E_ACCESSDENIED {
        TrashError::PermissionDenied(err.message())
    } else if code == HRESULT::from_win32(ERROR_SHARING_VIOLATION.0) {
        TrashError::Busy(err.message())
    } else if code == HRESULT::from_win32(2) || code == HRESULT::from_win32(3) {
        TrashError::NotFound(err.message())
    } else {
        TrashError::Failed(format!("HRESULT({:?}): {}", code, err.message()))
    }
}

/// 读取 NTFS 物理磁盘占用、重解析点与 OneDrive 云端占位属性（绝不触发云盘回拉下载）。
pub fn inspect_file_metadata(path: &Path) -> io::Result<PhysicalSizeInfo> {
    let meta = fs::symlink_metadata(path)?;
    let attrs = meta.file_attributes();
    let is_reparse = meta.file_type().is_symlink() || (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
    let is_cloud_placeholder = (attrs
        & (FILE_ATTRIBUTE_OFFLINE
            | FILE_ATTRIBUTE_RECALL_ON_OPEN
            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS))
        != 0;
    let logical_bytes = meta.len();

    let physical_bytes = if is_cloud_placeholder || is_reparse || meta.is_dir() {
        0
    } else {
        query_compressed_file_size(path).unwrap_or(logical_bytes)
    };

    Ok(PhysicalSizeInfo {
        logical_bytes,
        physical_bytes,
        is_cloud_placeholder,
        is_symlink_or_reparse: is_reparse,
        device_id: None,
        inode: None,
        link_count: 1,
    })
}

fn query_compressed_file_size(path: &Path) -> Option<u64> {
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let mut high: u32 = 0;
    // SAFETY: wide 为以 NUL 结尾的 UTF-16 路径指针，high 为有效可写 u32 指针。
    let low = unsafe { GetCompressedFileSizeW(PCWSTR::from_raw(wide.as_ptr()), Some(&mut high)) };
    if low == INVALID_FILE_SIZE && io::Error::last_os_error().raw_os_error() != Some(0) {
        return None;
    }
    Some(((high as u64) << 32) | (low as u64))
}

/// 当用户直接从资源管理器双击启动桌面界面（控制台仅归当前进程独占）时，释放自动弹出的黑框控制台；
/// 若用户是在已有终端（cmd / PowerShell）中运行命令，则绝不影响原终端窗口。
pub fn detach_console_if_owned() {
    let mut pids = [0u32; 2];
    // SAFETY: pids 为有效定长数组切片。
    let count = unsafe { GetConsoleProcessList(&mut pids) };
    if count == 1 {
        // SAFETY: 当前进程独占此控制台，安全释放避免残留黑色命令行窗口。
        let _ = unsafe { FreeConsole() };
    }
}

const DRIVE_FIXED: u32 = 3;

/// 查询指定路径所在磁盘卷的只读容量信息（调用 `GetDiskFreeSpaceExW`）。
pub fn query_disk_volume(path: &Path) -> Option<DiskVolumeInfo> {
    let mut probe = path;
    while !probe.exists() {
        probe = probe.parent()?;
    }

    let mut wide: Vec<u16> = probe.as_os_str().encode_wide().collect();
    wide.push(0);

    let mut free_for_caller: u64 = 0;
    let mut total_bytes: u64 = 0;
    let mut total_free: u64 = 0;
    // SAFETY: wide 为以 NUL 结尾的 UTF-16 路径，输出指针均有效。
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            PCWSTR::from_raw(wide.as_ptr()),
            Some(&mut free_for_caller),
            Some(&mut total_bytes),
            Some(&mut total_free),
        )
    };
    if ok.is_err() || total_bytes == 0 {
        return None;
    }

    let used_bytes = total_bytes.saturating_sub(free_for_caller);
    let system_drive = std::env::var("SYSTEMDRIVE")
        .unwrap_or_else(|_| "C:".to_string())
        .to_ascii_uppercase();
    let mount_str = probe.display().to_string();
    let is_system = mount_str.to_ascii_uppercase().starts_with(&system_drive);

    Some(DiskVolumeInfo {
        name: mount_str,
        mount_point: probe.to_path_buf(),
        total_bytes,
        available_bytes: free_for_caller,
        used_bytes,
        is_system,
    })
}

/// 枚举 Windows 本机固定磁盘分区（如 `C:\`、`D:\`）及其卷标与实时容量。
pub fn list_local_volumes() -> Vec<DiskVolumeInfo> {
    // SAFETY: 无参数 Win32 API，返回逻辑盘位掩码。
    let mask = unsafe { GetLogicalDrives() };
    let system_drive = std::env::var("SYSTEMDRIVE")
        .unwrap_or_else(|_| "C:".to_string())
        .to_ascii_uppercase();

    let mut volumes = Vec::new();
    for bit in 0u32..26 {
        if (mask & (1 << bit)) == 0 {
            continue;
        }
        let letter = (b'A' + bit as u8) as char;
        let root_str = format!("{letter}:\\");
        let mut wide_root: Vec<u16> = root_str.encode_utf16().collect();
        wide_root.push(0);

        // SAFETY: wide_root 为以 NUL 结尾的盘符根路径。
        let drive_type = unsafe { GetDriveTypeW(PCWSTR::from_raw(wide_root.as_ptr())) };
        if drive_type != DRIVE_FIXED {
            continue;
        }

        let mount_path = PathBuf::from(&root_str);
        let Some(mut vol) = query_disk_volume(&mount_path) else {
            continue;
        };

        let label = read_windows_volume_label(&wide_root);
        let drive_code = format!("{letter}:");
        vol.name = if label.is_empty() {
            format!("本地磁盘 ({drive_code})")
        } else {
            format!("{label} ({drive_code})")
        };
        vol.is_system = drive_code.eq_ignore_ascii_case(&system_drive);
        volumes.push(vol);
    }

    volumes
}

fn read_windows_volume_label(wide_root: &[u16]) -> String {
    let mut name_buf = [0u16; 261];
    // SAFETY: wide_root 以 NUL 结尾，name_buf 为有效可写缓冲区。
    let res = unsafe {
        GetVolumeInformationW(
            PCWSTR::from_raw(wide_root.as_ptr()),
            Some(&mut name_buf),
            None,
            None,
            None,
            None,
        )
    };
    if res.is_err() {
        return String::new();
    }
    let len = name_buf
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(name_buf.len());
    String::from_utf16_lossy(&name_buf[..len]).trim().to_string()
}
