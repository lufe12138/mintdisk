use mintdisk_core::{
    DiskVolumeInfo, PhysicalSizeInfo, PlatformAppRecord, PlatformTrash, RawCpuTicks,
    RawMemorySample, RawNetSample, RawProcessSample, RawSystemSample, SystemHardwareInfo,
    TrashError,
};
use std::collections::HashSet;
use std::fs;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Foundation::{
    CloseHandle, E_ABORT, E_ACCESSDENIED, ERROR_NO_MORE_ITEMS, ERROR_SHARING_VIOLATION,
    ERROR_SUCCESS, FILETIME, HANDLE, HWND, RPC_E_CHANGED_MODE, S_FALSE, S_OK,
};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDIBits, GetObjectW, HBITMAP, HDC, HGDIOBJ,
};
use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAGS_AND_ATTRIBUTES, GetCompressedFileSizeW, GetDiskFreeSpaceExW, GetDriveTypeW,
    GetLogicalDrives, GetVolumeInformationW, INVALID_FILE_SIZE,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
    CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Console::{FreeConsole, GetConsoleProcessList};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
    REG_DWORD, REG_EXPAND_SZ, REG_SAM_FLAGS, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegEnumKeyExW,
    RegOpenKeyExW, RegQueryValueExW,
};
use windows::Win32::System::SystemInformation::{
    GetSystemInfo, GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX, SYSTEM_INFO,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, GetSystemTimes, OpenProcess, PROCESS_NAME_FORMAT,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Shell::{
    ExtractIconExW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
    FOF_WANTNUKEWARNING, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FileOperation, IFileOperation,
    IFileOperationProgressSink, IFileOperationProgressSink_Impl, IShellItem,
    SHCreateItemFromParsingName, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW,
    ShellExecuteW, TSF_DELETE_RECYCLE_IF_POSSIBLE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GetIconInfo, HICON, ICONINFO, SW_SHOWNORMAL,
};
use windows_core::{HRESULT, PCWSTR, PWSTR, Ref, implement};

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

/// 同步 Windows 11 原生窗口标题栏背景色、文字色与深浅沉浸模式，使标题栏与下方画布完全融合无色差。
/// Windows 10 不支持 `DWMWA_CAPTION_COLOR` 时自动静默忽略并保留深色标题栏兼容。
pub fn apply_window_titlebar_style(
    hwnd_raw: isize,
    dark_mode: bool,
    caption_rgb: Option<(u8, u8, u8)>,
    text_rgb: Option<(u8, u8, u8)>,
) {
    if hwnd_raw == 0 {
        return;
    }
    let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
    let dark_val: i32 = i32::from(dark_mode);
    // SAFETY: hwnd 为当前进程有效窗口句柄，dark_val 指向 4 字节只读整型。
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark_val as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        )
    };

    if let Some((r, g, b)) = caption_rgb {
        // Win32 COLORREF 字节序为 0x00BBGGRR
        let colorref: u32 = (u32::from(b) << 16) | (u32::from(g) << 8) | u32::from(r);
        // SAFETY: colorref 指向 4 字节合法 COLORREF 值。
        let _ = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_CAPTION_COLOR,
                (&colorref as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            )
        };
    }

    if let Some((r, g, b)) = text_rgb {
        let colorref: u32 = (u32::from(b) << 16) | (u32::from(g) << 8) | u32::from(r);
        // SAFETY: colorref 指向 4 字节合法 COLORREF 值。
        let _ = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_TEXT_COLOR,
                (&colorref as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            )
        };
    }
}

/// 为 Windows 11 无边框托盘悬浮卡应用原生圆角、阴影与细边框。
pub fn apply_popover_window_style(hwnd_raw: isize, dark_mode: bool) {
    if hwnd_raw == 0 {
        return;
    }
    let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
    let dark_val: i32 = i32::from(dark_mode);
    // SAFETY: hwnd 为当前进程有效窗口句柄，各属性指针与字节长度严格匹配 Win32 DWM 文档。
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark_val as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        )
    };

    let corner: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
            std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        )
    };

    let (r, g, b): (u8, u8, u8) = if dark_mode {
        (0x4a, 0x3b, 0x30)
    } else {
        (0xd8, 0xd1, 0xc7)
    };
    let border_colorref: u32 = (u32::from(b) << 16) | (u32::from(g) << 8) | u32::from(r);
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&border_colorref as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        )
    };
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

struct RegKeyGuard(HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        // SAFETY: 仅释放本守卫通过 RegOpenKeyExW 成功打开的句柄。
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

/// 枚举 Windows 注册表四视图（HKLM/HKCU × 64/32 位）中已安装的桌面软件（只读）。
pub fn discover_installed_apps() -> Vec<PlatformAppRecord> {
    const UNINSTALL_SUBKEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
    let views: &[(HKEY, REG_SAM_FLAGS, &str, bool)] = &[
        (HKEY_LOCAL_MACHINE, KEY_READ | KEY_WOW64_64KEY, "hklm64", false),
        (HKEY_LOCAL_MACHINE, KEY_READ | KEY_WOW64_32KEY, "hklm32", false),
        (HKEY_CURRENT_USER, KEY_READ | KEY_WOW64_64KEY, "hkcu64", true),
        (HKEY_CURRENT_USER, KEY_READ | KEY_WOW64_32KEY, "hkcu32", true),
    ];

    let mut apps = Vec::new();
    let mut seen_dedup: HashSet<String> = HashSet::new();

    for &(hive, sam, tag, is_user_scope) in views {
        enumerate_uninstall_view(hive, UNINSTALL_SUBKEY, sam, tag, is_user_scope, &mut seen_dedup, &mut apps);
    }

    apps
}

fn enumerate_uninstall_view(
    hive: HKEY,
    subkey: &str,
    sam: REG_SAM_FLAGS,
    tag: &str,
    is_user_scope: bool,
    seen_dedup: &mut HashSet<String>,
    out: &mut Vec<PlatformAppRecord>,
) {
    let wide_sub = to_wide_nul(subkey);
    let mut root_handle = HKEY::default();
    // SAFETY: wide_sub 以 NUL 结尾，root_handle 为有效输出指针。
    let open_err = unsafe {
        RegOpenKeyExW(
            hive,
            PCWSTR::from_raw(wide_sub.as_ptr()),
            None,
            sam,
            &mut root_handle,
        )
    };
    if open_err != ERROR_SUCCESS {
        return;
    }
    let _root_guard = RegKeyGuard(root_handle);

    let mut index = 0u32;
    let mut name_buf = [0u16; 260];
    loop {
        let mut name_len = name_buf.len() as u32;
        // SAFETY: root_handle 为已打开注册表键，name_buf 为可写缓冲区。
        let enum_err = unsafe {
            RegEnumKeyExW(
                root_handle,
                index,
                Some(PWSTR::from_raw(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                None,
                None,
                None,
            )
        };
        if enum_err == ERROR_NO_MORE_ITEMS {
            break;
        }
        index += 1;
        if enum_err != ERROR_SUCCESS || name_len == 0 {
            continue;
        }

        let key_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
        let wide_child = to_wide_nul(&key_name);
        let mut child_handle = HKEY::default();
        // SAFETY: 打开枚举出的子键读取只读属性。
        let child_err = unsafe {
            RegOpenKeyExW(
                root_handle,
                PCWSTR::from_raw(wide_child.as_ptr()),
                None,
                sam,
                &mut child_handle,
            )
        };
        if child_err != ERROR_SUCCESS {
            continue;
        }
        let _child_guard = RegKeyGuard(child_handle);

        if reg_read_dword(child_handle, "SystemComponent") == Some(1) {
            continue;
        }
        if reg_read_string(child_handle, "ParentKeyName").is_some() {
            continue;
        }
        if let Some(release_type) = reg_read_string(child_handle, "ReleaseType") {
            let low = release_type.to_ascii_lowercase();
            if low.contains("update") || low.contains("hotfix") {
                continue;
            }
        }

        let Some(display_name) = reg_read_string(child_handle, "DisplayName") else {
            continue;
        };
        let uninstall_cmd = reg_read_string(child_handle, "UninstallString");
        let install_loc = reg_read_string(child_handle, "InstallLocation")
            .map(|s| s.trim_matches('"').trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        if uninstall_cmd.is_none() && install_loc.is_none() {
            continue;
        }

        let version = reg_read_string(child_handle, "DisplayVersion");
        let publisher = reg_read_string(child_handle, "Publisher");
        let display_icon = reg_read_string(child_handle, "DisplayIcon");
        let estimated_kb = reg_read_dword(child_handle, "EstimatedSize").unwrap_or(0);
        let estimated_bytes = u64::from(estimated_kb).saturating_mul(1024);

        // 按（小写名称 + 版本）去重，避免 64/32 视图映射出同一条软件
        let dedup_key = format!(
            "{}::{}",
            display_name.to_ascii_lowercase(),
            version.as_deref().unwrap_or("").to_ascii_lowercase()
        );
        if !seen_dedup.insert(dedup_key) {
            continue;
        }

        let icon_path = resolve_win_app_icon_source(
            display_icon.as_deref(),
            uninstall_cmd.as_deref(),
            install_loc.as_deref(),
            &display_name,
        );

        out.push(PlatformAppRecord {
            id: format!("{tag}:{key_name}"),
            name: display_name,
            version,
            publisher,
            bundle_id: None,
            install_path: install_loc,
            uninstall_command: uninstall_cmd,
            estimated_bytes,
            modified_epoch_secs: None,
            is_user_scope,
            icon_path,
        });
    }
}

/// 通过 Win32 `ShellExecuteW` 启动软件官方卸载程序（不经 cmd.exe 拼接，按需弹出系统原生 UAC 确认）。
pub fn launch_uninstall_command(raw_command: &str) -> Result<(), String> {
    let (exe, params) = split_windows_command(raw_command)
        .ok_or_else(|| "无法解析该应用的官方卸载命令".to_string())?;
    let exe_expanded = expand_simple_env_vars(&exe);
    let params_normalized = normalize_msi_uninstall_params(&exe_expanded, &params);

    let wide_verb = to_wide_nul("open");
    let wide_exe = to_wide_nul(&exe_expanded);
    let wide_params = if params_normalized.is_empty() {
        None
    } else {
        Some(to_wide_nul(&params_normalized))
    };

    // SAFETY: 所有宽字符串均以 NUL 结尾，在 ShellExecuteW 返回前保持存活。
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
        return Err(format!(
            "拉起系统官方卸载程序失败（ShellExecuteW 返回码 {}）",
            hinst.0 as isize
        ));
    }
    Ok(())
}

fn split_windows_command(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('"') {
        let end_quote = rest.find('"')?;
        let exe = rest[..end_quote].trim().to_string();
        let params = rest[end_quote + 1..].trim().to_string();
        return if exe.is_empty() { None } else { Some((exe, params)) };
    }

    // 处理未加引号但带空格的 `.exe` 路径（例如 `C:\Program Files\App\uninst.exe /S`）
    let lower = trimmed.to_ascii_lowercase();
    for ext in [".exe", ".msi", ".bat", ".cmd"] {
        if let Some(pos) = lower.find(ext) {
            let split_at = pos + ext.len();
            let boundary_ok = trimmed
                .as_bytes()
                .get(split_at)
                .is_none_or(|b| b.is_ascii_whitespace());
            if boundary_ok {
                let exe = trimmed[..split_at].trim().to_string();
                let params = trimmed[split_at..].trim().to_string();
                return Some((exe, params));
            }
        }
    }

    match trimmed.find(char::is_whitespace) {
        Some(idx) => Some((
            trimmed[..idx].trim().to_string(),
            trimmed[idx..].trim().to_string(),
        )),
        None => Some((trimmed.to_string(), String::new())),
    }
}

fn normalize_msi_uninstall_params(exe: &str, params: &str) -> String {
    let lower_exe = exe.to_ascii_lowercase();
    if !lower_exe.ends_with("msiexec.exe") && lower_exe != "msiexec" {
        return params.to_string();
    }
    // 注册表里不少 MSI 软件把 UninstallString 写成 `MsiExec.exe /I{GUID}`，直接改成 `/X` 弹出卸载向导
    if let Some(rest) = params.strip_prefix("/I").or_else(|| params.strip_prefix("/i")) {
        format!("/X{rest}")
    } else {
        params.to_string()
    }
}

fn expand_simple_env_vars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('%') {
            let var_name = &after[..end];
            if !var_name.is_empty()
                && let Ok(val) = std::env::var(var_name)
            {
                out.push_str(&val);
            } else {
                out.push('%');
                out.push_str(var_name);
                out.push('%');
            }
            rest = &after[end + 1..];
        } else {
            out.push('%');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn reg_read_string(hkey: HKEY, value_name: &str) -> Option<String> {
    let wide_name = to_wide_nul(value_name);
    let mut reg_type = REG_VALUE_TYPE::default();
    let mut byte_len = 0u32;
    // SAFETY: 首次查询仅获取值类型与字节长度。
    let err = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR::from_raw(wide_name.as_ptr()),
            None,
            Some(&mut reg_type),
            None,
            Some(&mut byte_len),
        )
    };
    if err != ERROR_SUCCESS || byte_len < 2 || (reg_type != REG_SZ && reg_type != REG_EXPAND_SZ) {
        return None;
    }

    let mut buf = vec![0u8; byte_len as usize];
    // SAFETY: buf 长度等于上次查询返回的 byte_len。
    let err2 = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR::from_raw(wide_name.as_ptr()),
            None,
            Some(&mut reg_type),
            Some(buf.as_mut_ptr()),
            Some(&mut byte_len),
        )
    };
    if err2 != ERROR_SUCCESS {
        return None;
    }

    let (chunks, _) = buf[..byte_len as usize].as_chunks::<2>();
    let u16_slice: Vec<u16> = chunks
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .collect();
    let end = u16_slice
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(u16_slice.len());
    let text = String::from_utf16_lossy(&u16_slice[..end]).trim().to_string();
    if text.is_empty() { None } else { Some(text) }
}

fn reg_read_dword(hkey: HKEY, value_name: &str) -> Option<u32> {
    let wide_name = to_wide_nul(value_name);
    let mut reg_type = REG_VALUE_TYPE::default();
    let mut val = 0u32;
    let mut byte_len = std::mem::size_of::<u32>() as u32;
    // SAFETY: val 为 4 字节有效可写目标。
    let err = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR::from_raw(wide_name.as_ptr()),
            None,
            Some(&mut reg_type),
            Some((&mut val as *mut u32).cast::<u8>()),
            Some(&mut byte_len),
        )
    };
    if err == ERROR_SUCCESS && reg_type == REG_DWORD {
        Some(val)
    } else {
        None
    }
}

fn to_wide_nul(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

struct WinHandleGuard(HANDLE);

impl Drop for WinHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: 仅释放本守卫拥有的有效 Win32 句柄。
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

/// 采集 Windows 当前瞬时系统健康原始快照（纯 Win32 只读 API，零子进程、零常驻）。
pub fn sample_raw_system_state() -> RawSystemSample {
    let mut sys_info = SYSTEM_INFO::default();
    // SAFETY: sys_info 为有效可写结构。
    unsafe { GetSystemInfo(&mut sys_info) };
    let cpu_cores = sys_info.dwNumberOfProcessors.max(1);
    let cpu_model = read_windows_cpu_name().unwrap_or_else(|| "Windows CPU".to_string());
    let uptime_secs = unsafe { GetTickCount64() } / 1000;
    let memory = query_win_memory();

    let hardware = SystemHardwareInfo {
        cpu_model,
        cpu_cores,
        os_display: "Windows".to_string(),
        arch: std::env::consts::ARCH.to_string(),
        total_memory_bytes: memory.total_bytes,
        uptime_secs,
    };

    let cpu_ticks = query_win_cpu_ticks();
    let volumes = list_local_volumes();
    let network = query_win_network();
    let processes = query_win_processes();

    RawSystemSample {
        hardware,
        cpu_ticks,
        load_avg_1m: None,
        memory,
        volumes,
        network,
        processes,
    }
}

fn read_windows_cpu_name() -> Option<String> {
    let sub = to_wide_nul(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0");
    let mut hkey = HKEY::default();
    // SAFETY: 只读打开处理器型号注册表键。
    let err = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR::from_raw(sub.as_ptr()),
            None,
            KEY_READ,
            &mut hkey,
        )
    };
    if err != ERROR_SUCCESS {
        return None;
    }
    let _guard = RegKeyGuard(hkey);
    reg_read_string(hkey, "ProcessorNameString")
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((u64::from(ft.dwHighDateTime)) << 32) | u64::from(ft.dwLowDateTime)
}

fn query_win_cpu_ticks() -> RawCpuTicks {
    let mut idle = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: 三个输出指针均有效。
    if unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.is_err() {
        return RawCpuTicks::default();
    }
    let idle_u = filetime_to_u64(idle);
    let kernel_u = filetime_to_u64(kernel);
    let user_u = filetime_to_u64(user);
    // Win32 GetSystemTimes 中 kernel 包含 idle，必须扣除 idle 才是真实系统态耗时
    let sys_only = kernel_u.saturating_sub(idle_u);
    RawCpuTicks {
        user: user_u,
        system: sys_only,
        idle: idle_u,
    }
}

fn query_win_memory() -> RawMemorySample {
    let mut mem = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..MEMORYSTATUSEX::default()
    };
    // SAFETY: dwLength 已按 MSDN 规范设置为结构体大小。
    if unsafe { GlobalMemoryStatusEx(&mut mem) }.is_err() {
        return RawMemorySample::default();
    }
    let used_bytes = mem.ullTotalPhys.saturating_sub(mem.ullAvailPhys);
    let commit_used = mem.ullTotalPageFile.saturating_sub(mem.ullAvailPageFile);
    let swap_used_bytes = commit_used.saturating_sub(used_bytes);
    RawMemorySample {
        total_bytes: mem.ullTotalPhys,
        used_bytes,
        swap_used_bytes,
    }
}

fn query_win_network() -> RawNetSample {
    let mut table_ptr: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    // SAFETY: GetIfTable2 分配 MIB_IF_TABLE2，随后必定由 FreeMibTable 释放。
    let err = unsafe { GetIfTable2(&mut table_ptr) };
    if err != ERROR_SUCCESS || table_ptr.is_null() {
        return RawNetSample::default();
    }

    let mut rx_bytes = 0u64;
    let mut tx_bytes = 0u64;
    let mut best_name = String::new();
    let mut best_sum = 0u64;

    // SAFETY: table_ptr 非空且 NumEntries 由系统保证有效。
    unsafe {
        let count = (*table_ptr).NumEntries as usize;
        let rows = std::slice::from_raw_parts((*table_ptr).Table.as_ptr(), count);
        for row in rows {
            // OperStatus == 1 (IfOperStatusUp)，跳过回环(24)和隧道(131)
            if row.OperStatus.0 != 1 || row.Type == 24 || row.Type == 131 {
                continue;
            }
            // 仅汇总物理以太网(6)与无线网卡(71)或硬件接口
            if row.Type != 6 && row.Type != 71 {
                continue;
            }
            rx_bytes = rx_bytes.saturating_add(row.InOctets);
            tx_bytes = tx_bytes.saturating_add(row.OutOctets);
            let sum = row.InOctets.saturating_add(row.OutOctets);
            if sum >= best_sum {
                best_sum = sum;
                let end = row
                    .Alias
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(row.Alias.len());
                let alias = String::from_utf16_lossy(&row.Alias[..end]).trim().to_string();
                best_name = if alias.is_empty() {
                    if row.Type == 71 {
                        "Wi-Fi".to_string()
                    } else {
                        "Ethernet".to_string()
                    }
                } else {
                    alias
                };
            }
        }
        FreeMibTable(table_ptr.cast());
    }

    RawNetSample {
        rx_bytes,
        tx_bytes,
        interface_name: if best_name.is_empty() {
            "网络".to_string()
        } else {
            best_name
        },
    }
}

fn query_win_processes() -> Vec<RawProcessSample> {
    // SAFETY: 只读创建系统进程快照，由 WinHandleGuard 自动释放。
    let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return Vec::new();
    };
    let _snap_guard = WinHandleGuard(snap);

    let mut pe = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..PROCESSENTRY32W::default()
    };
    // SAFETY: dwSize 已正确设置。
    if unsafe { Process32FirstW(snap, &mut pe) }.is_err() {
        return Vec::new();
    }

    let mut out = Vec::new();
    loop {
        let pid = pe.th32ProcessID;
        if pid > 4 {
            let end = pe
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(pe.szExeFile.len());
            let name = String::from_utf16_lossy(&pe.szExeFile[..end]).trim().to_string();
            if !name.is_empty()
                && let Ok(proc_handle) =
                    // SAFETY: 仅请求最小只读查询权限，不触碰高特权系统进程。
                    (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
            {
                let _proc_guard = WinHandleGuard(proc_handle);
                let mut pmc = PROCESS_MEMORY_COUNTERS {
                    cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
                    ..PROCESS_MEMORY_COUNTERS::default()
                };
                let memory_bytes = if unsafe {
                    GetProcessMemoryInfo(
                        proc_handle,
                        &mut pmc,
                        std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
                    )
                }
                .is_ok()
                {
                    pmc.WorkingSetSize as u64
                } else {
                    0
                };

                let mut create_t = FILETIME::default();
                let mut exit_t = FILETIME::default();
                let mut kernel_t = FILETIME::default();
                let mut user_t = FILETIME::default();
                let cpu_time_ns = if unsafe {
                    GetProcessTimes(
                        proc_handle,
                        &mut create_t,
                        &mut exit_t,
                        &mut kernel_t,
                        &mut user_t,
                    )
                }
                .is_ok()
                {
                    filetime_to_u64(kernel_t)
                        .saturating_add(filetime_to_u64(user_t))
                        .saturating_mul(100)
                } else {
                    0
                };

                let executable_path = query_win_process_image_path(proc_handle);

                out.push(RawProcessSample {
                    pid,
                    name,
                    memory_bytes,
                    cpu_time_ns,
                    executable_path,
                });
            }
        }

        // SAFETY: 继续枚举下一条快照进程。
        if unsafe { Process32NextW(snap, &mut pe) }.is_err() {
            break;
        }
    }

    out
}

fn query_win_process_image_path(proc_handle: HANDLE) -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: proc_handle 拥有 PROCESS_QUERY_LIMITED_INFORMATION 权限，buf 为有效 UTF-16 缓冲区。
    let ok = unsafe {
        QueryFullProcessImageNameW(
            proc_handle,
            PROCESS_NAME_FORMAT(0),
            PWSTR::from_raw(buf.as_mut_ptr()),
            &mut len,
        )
    };
    if ok.is_err() || len == 0 {
        return None;
    }
    let path_str = String::from_utf16_lossy(&buf[..len as usize]);
    if path_str.is_empty() {
        None
    } else {
        Some(PathBuf::from(path_str))
    }
}

fn resolve_win_app_icon_source(
    display_icon: Option<&str>,
    uninstall_cmd: Option<&str>,
    install_loc: Option<&Path>,
    app_name: &str,
) -> Option<String> {
    if let Some(raw) = display_icon.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(raw.to_string());
    }
    if let Some(cmd) = uninstall_cmd
        && let Some((exe, _)) = split_windows_command(cmd)
    {
        let expanded = expand_simple_env_vars(&exe);
        let low = expanded.to_ascii_lowercase();
        if low.ends_with(".exe")
            && !low.ends_with("msiexec.exe")
            && !low.ends_with("rundll32.exe")
            && Path::new(&expanded).is_file()
        {
            return Some(expanded);
        }
    }
    if let Some(dir) = install_loc
        && dir.is_dir()
        && let Ok(entries) = fs::read_dir(dir)
    {
        let app_low = app_name.to_ascii_lowercase();
        let mut fallback_exe: Option<PathBuf> = None;
        for entry in entries.flatten() {
            let path = entry.path();
            if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
            {
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if stem.contains("unins") || stem.contains("setup") || stem.contains("update") {
                    continue;
                }
                if !stem.is_empty() && app_low.contains(&stem) {
                    return Some(path.display().to_string());
                }
                if fallback_exe.is_none() {
                    fallback_exe = Some(path);
                }
            }
        }
        if let Some(fb) = fallback_exe {
            return Some(fb.display().to_string());
        }
    }
    None
}

struct IconGuard(HICON);
impl Drop for IconGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: 释放本守卫拥有的有效 HICON 句柄。
            let _ = unsafe { DestroyIcon(self.0) };
        }
    }
}

struct GdiObjGuard(HGDIOBJ);
impl Drop for GdiObjGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: 释放本守卫拥有的 GDI 位图对象。
            let _ = unsafe { DeleteObject(self.0) };
        }
    }
}

struct DcGuard(HDC);
impl Drop for DcGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: 释放本守卫创建的兼容内存 DC。
            let _ = unsafe { DeleteDC(self.0) };
        }
    }
}

fn parse_icon_spec(raw: &str) -> Option<(String, i32)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    // 处理形如 `"C:\Path\App.exe",0` 或 `C:\Path\App.exe,-101` 的注册表 DisplayIcon 字符串
    let (path_part, index) = if let Some(rest) = trimmed.strip_prefix('"') {
        if let Some(end_q) = rest.find('"') {
            let p = &rest[..end_q];
            let tail = rest[end_q + 1..].trim();
            let idx = tail
                .strip_prefix(',')
                .and_then(|s| s.trim().parse::<i32>().ok())
                .unwrap_or(0);
            (p, idx)
        } else {
            (rest, 0)
        }
    } else if let Some((left, right)) = trimmed.rsplit_once(',')
        && let Ok(idx) = right.trim().parse::<i32>()
    {
        (left.trim(), idx)
    } else {
        (trimmed, 0)
    };

    let expanded = expand_simple_env_vars(path_part.trim_matches('"').trim());
    if expanded.is_empty() {
        None
    } else {
        Some((expanded, index))
    }
}

/// 从 Windows 注册表 `DisplayIcon` 或 `.exe` / `.ico` / `.dll` 提取真实彩色应用图标并编码为 PNG 字节。
pub fn extract_icon_png(icon_spec: &str) -> Option<Vec<u8>> {
    let (path_str, icon_index) = parse_icon_spec(icon_spec)?;
    let path = Path::new(&path_str);
    if !path.is_file() {
        return None;
    }

    // 极少数现代应用在 DisplayIcon 中直接指向 PNG 文件
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("png"))
        && let Ok(meta) = fs::metadata(path)
        && meta.len() <= 2 * 1024 * 1024
        && let Ok(bytes) = fs::read(path)
        && bytes.starts_with(b"\x89PNG\r\n\x1a\n")
    {
        return Some(bytes);
    }

    let wide = to_wide_nul(&path_str);
    let mut hicon = HICON::default();
    // SAFETY: wide 为以 NUL 结尾的 UTF-16 路径，提取 1 个大图标句柄。
    let extracted = unsafe {
        ExtractIconExW(
            PCWSTR::from_raw(wide.as_ptr()),
            icon_index,
            Some(&mut hicon),
            None,
            1,
        )
    };

    if extracted == 0 || hicon.is_invalid() {
        let mut sfi = SHFILEINFOW::default();
        // SAFETY: 回退调用 SHGetFileInfoW 获取外壳关联图标。
        let res = unsafe {
            SHGetFileInfoW(
                PCWSTR::from_raw(wide.as_ptr()),
                FILE_FLAGS_AND_ATTRIBUTES(0),
                Some(&mut sfi),
                std::mem::size_of::<SHFILEINFOW>() as u32,
                SHGFI_ICON | SHGFI_LARGEICON,
            )
        };
        if res == 0 || sfi.hIcon.is_invalid() {
            return None;
        }
        hicon = sfi.hIcon;
    }
    let _icon_guard = IconGuard(hicon);

    hicon_to_png(hicon)
}

fn hicon_to_png(hicon: HICON) -> Option<Vec<u8>> {
    let mut icon_info = ICONINFO::default();
    // SAFETY: hicon 为有效图标句柄，GetIconInfo 返回的位图句柄将由守卫释放。
    if unsafe { GetIconInfo(hicon, &mut icon_info) }.is_err() {
        return None;
    }
    let _color_guard = GdiObjGuard(HGDIOBJ(icon_info.hbmColor.0));
    let _mask_guard = GdiObjGuard(HGDIOBJ(icon_info.hbmMask.0));

    if icon_info.hbmColor.is_invalid() {
        return None;
    }

    let mut bmp = BITMAP::default();
    // SAFETY: 读取颜色位图宽高。
    let obj_rc = unsafe {
        GetObjectW(
            HGDIOBJ(icon_info.hbmColor.0),
            std::mem::size_of::<BITMAP>() as i32,
            Some((&mut bmp as *mut BITMAP).cast()),
        )
    };
    if obj_rc == 0 || bmp.bmWidth <= 0 || bmp.bmHeight <= 0 || bmp.bmWidth > 512 || bmp.bmHeight > 512 {
        return None;
    }

    let width = bmp.bmWidth as usize;
    let height = bmp.bmHeight as usize;
    let hdc = unsafe { CreateCompatibleDC(None) };
    if hdc.is_invalid() {
        return None;
    }
    let _dc_guard = DcGuard(hdc);

    let mut bgra = read_bitmap_bgra(hdc, icon_info.hbmColor, width, height)?;

    // 兼容传统无 Alpha 通道（Alpha 全 0）的 24 位图标：从 hbmMask 还原透明蒙版
    let has_any_alpha = bgra.as_chunks::<4>().0.iter().any(|px| px[3] != 0);
    if !has_any_alpha
        && !icon_info.hbmMask.is_invalid()
        && let Some(mask_bgra) = read_bitmap_bgra(hdc, icon_info.hbmMask, width, height)
    {
        for (px, mpx) in bgra
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(mask_bgra.as_chunks::<4>().0.iter())
        {
            px[3] = if mpx[0] == 0 { 255 } else { 0 };
        }
    }

    // BGRA -> RGBA
    for px in bgra.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }

    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width as u32, height as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(&bgra).ok()?;
    }
    Some(out)
}

fn read_bitmap_bgra(hdc: HDC, hbm: HBITMAP, width: usize, height: usize) -> Option<Vec<u8>> {
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            // 负高度请求自顶向下的像素排列，直接匹配 PNG 扫描行顺序
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..BITMAPINFOHEADER::default()
        },
        ..BITMAPINFO::default()
    };
    let mut buf = vec![0u8; width * height * 4];
    // SAFETY: buf 尺寸精确等于 width * height * 4 字节，bmiHeader 已按 MSDN 初始化。
    let scanlines = unsafe {
        GetDIBits(
            hdc,
            hbm,
            0,
            height as u32,
            Some(buf.as_mut_ptr().cast()),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    if scanlines == 0 { None } else { Some(buf) }
}
