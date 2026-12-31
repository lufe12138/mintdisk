use mintdisk_core::{
    DiskVolumeInfo, PhysicalSizeInfo, PlatformAppRecord, PlatformTrash, RawCpuTicks,
    RawMemorySample, RawNetSample, RawProcessSample, RawSystemSample, SystemHardwareInfo,
    TrashError,
};
use objc2::{AnyThread, MainThreadMarker};
use objc2::rc::autoreleasepool;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBitmapImageFileType, NSBitmapImageRep,
    NSCalibratedRGBColorSpace, NSCompositingOperation, NSGraphicsContext, NSImage, NSWorkspace,
};
use objc2_foundation::{
    NSData, NSDictionary, NSFileManager, NSPoint, NSPropertyListMutabilityOptions,
    NSPropertyListSerialization, NSRect, NSSize, NSString, NSURL,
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
            let vol_name = entry.file_name().to_string_lossy().into_owned();
            if matches!(vol_name.as_str(), "Recovery" | "Preboot" | "VM" | "Update") {
                continue;
            }
            // 跳过只读挂载的 .dmg 镜像，仅列出真实可写本地/外接存储卷
            if is_readonly_mount(&path) {
                continue;
            }
            if let Some(mut vol) = query_disk_volume(&path)
                && vol.total_bytes >= 1024 * 1024 * 1024
            {
                vol.is_system = false;
                vol.mount_point = path;
                volumes.push(vol);
            }
        }
    }

    volumes
}

fn is_readonly_mount(path: &Path) -> bool {
    let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    let mut stat = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: c_path 为合法 NUL 结尾路径，stat 为有效未初始化结构体。
    if unsafe { libc::statvfs(c_path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return false;
    }
    // SAFETY: 返回 0 表示 stat 已完整初始化。
    let stat = unsafe { stat.assume_init() };
    (stat.f_flag & u64::from(libc::ST_RDONLY as u32)) != 0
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
        icon_path: Some(app_path.display().to_string()),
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

/// 采集 macOS 当前瞬时系统健康原始快照（基于 Mach / sysctl / libproc / getifaddrs，严格只读且零常驻）。
pub fn sample_raw_system_state() -> RawSystemSample {
    let total_mem = sysctl_u64("hw.memsize").unwrap_or(0);
    let cpu_cores = sysctl_u64("hw.ncpu").unwrap_or(1) as u32;
    let cpu_model = sysctl_string("machdep.cpu.brand_string")
        .or_else(|| sysctl_string("hw.model"))
        .unwrap_or_else(|| "Apple Silicon".to_string());
    let os_ver = sysctl_string("kern.osproductversion").unwrap_or_default();
    let os_display = if os_ver.is_empty() {
        "macOS".to_string()
    } else {
        format!("macOS {os_ver}")
    };
    let uptime_secs = query_mac_uptime_secs();

    let hardware = SystemHardwareInfo {
        cpu_model,
        cpu_cores,
        os_display,
        arch: std::env::consts::ARCH.to_string(),
        total_memory_bytes: total_mem,
        uptime_secs,
    };

    let cpu_ticks = query_mac_cpu_ticks();
    let load_avg_1m = query_mac_load_avg();
    let memory = query_mac_memory(total_mem);
    let volumes = list_local_volumes();
    let network = query_mac_network();
    let processes = query_mac_processes();

    RawSystemSample {
        hardware,
        cpu_ticks,
        load_avg_1m,
        memory,
        volumes,
        network,
        processes,
    }
}

fn sysctl_string(name: &str) -> Option<String> {
    let c_name = CString::new(name).ok()?;
    let mut len: libc::size_t = 0;
    // SAFETY: 先查询缓冲区大小，name 为合法 NUL 结尾字符串。
    if unsafe { libc::sysctlbyname(c_name.as_ptr(), std::ptr::null_mut(), &mut len, std::ptr::null_mut(), 0) } != 0
        || len == 0
    {
        return None;
    }
    let mut buf = vec![0u8; len];
    // SAFETY: buf 长度等于前次 sysctlbyname 返回的长度。
    if unsafe {
        libc::sysctlbyname(
            c_name.as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    } != 0
    {
        return None;
    }
    while buf.last() == Some(&0) {
        buf.pop();
    }
    let text = String::from_utf8_lossy(&buf).trim().to_string();
    if text.is_empty() { None } else { Some(text) }
}

fn sysctl_u64(name: &str) -> Option<u64> {
    let c_name = CString::new(name).ok()?;
    let mut val: u64 = 0;
    let mut len = std::mem::size_of::<u64>();
    // SAFETY: val 为 8 字节可写整数。
    if unsafe {
        libc::sysctlbyname(
            c_name.as_ptr(),
            (&mut val as *mut u64).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    } == 0
    {
        if len == 4 {
            // 部分 sysctl（如 hw.ncpu）返回 32 位整型
            Some(u64::from(val as u32))
        } else {
            Some(val)
        }
    } else {
        None
    }
}

fn query_mac_uptime_secs() -> u64 {
    let Ok(c_name) = CString::new("kern.boottime") else {
        return 0;
    };
    let mut tv = MaybeUninit::<libc::timeval>::uninit();
    let mut len = std::mem::size_of::<libc::timeval>();
    // SAFETY: tv 为合法未初始化 libc::timeval 缓冲区。
    let rc = unsafe {
        libc::sysctlbyname(
            c_name.as_ptr(),
            tv.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return 0;
    }
    // SAFETY: sysctlbyname 返回 0 后 tv 已完整初始化。
    let boot = unsafe { tv.assume_init() };
    let now_secs = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    now_secs.saturating_sub(boot.tv_sec.max(0) as u64)
}

#[repr(C)]
struct MachTimebaseInfo {
    numer: u32,
    denom: u32,
}

unsafe extern "C" {
    fn mach_host_self() -> libc::mach_port_t;
    fn mach_timebase_info(info: *mut MachTimebaseInfo) -> libc::kern_return_t;
}

fn query_mac_cpu_ticks() -> RawCpuTicks {
    let mut info = MaybeUninit::<libc::host_cpu_load_info>::uninit();
    let mut count = (std::mem::size_of::<libc::host_cpu_load_info>()
        / std::mem::size_of::<libc::integer_t>()) as libc::mach_msg_type_number_t;
    // SAFETY: Mach host_statistics 读取只读 CPU 时间片计数。
    let kr = unsafe {
        libc::host_statistics(
            mach_host_self(),
            libc::HOST_CPU_LOAD_INFO,
            info.as_mut_ptr().cast(),
            &mut count,
        )
    };
    if kr != libc::KERN_SUCCESS {
        return RawCpuTicks::default();
    }
    // SAFETY: KERN_SUCCESS 表示结构体已完全填充。
    let info = unsafe { info.assume_init() };
    let user = u64::from(info.cpu_ticks[libc::CPU_STATE_USER as usize])
        .saturating_add(u64::from(info.cpu_ticks[libc::CPU_STATE_NICE as usize]));
    let system = u64::from(info.cpu_ticks[libc::CPU_STATE_SYSTEM as usize]);
    let idle = u64::from(info.cpu_ticks[libc::CPU_STATE_IDLE as usize]);
    RawCpuTicks { user, system, idle }
}

fn query_mac_load_avg() -> Option<f64> {
    let mut loads = [0.0f64; 3];
    // SAFETY: loads 为长度为 3 的有效 f64 数组。
    let n = unsafe { libc::getloadavg(loads.as_mut_ptr(), 3) };
    if n >= 1 && loads[0].is_finite() {
        Some(loads[0])
    } else {
        None
    }
}

fn query_mac_memory(total_bytes: u64) -> RawMemorySample {
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(4096) as u64;
    let mut vm = MaybeUninit::<libc::vm_statistics64>::uninit();
    let mut count = (std::mem::size_of::<libc::vm_statistics64>()
        / std::mem::size_of::<libc::integer_t>()) as libc::mach_msg_type_number_t;
    // SAFETY: Mach host_statistics64 读取虚拟内存统计。
    let kr = unsafe {
        libc::host_statistics64(
            mach_host_self(),
            libc::HOST_VM_INFO64,
            vm.as_mut_ptr().cast(),
            &mut count,
        )
    };
    let used_bytes = if kr == libc::KERN_SUCCESS {
        // SAFETY: KERN_SUCCESS 表示 vm 已完整填充。
        let vm = unsafe { vm.assume_init() };
        // 与活动监视器主口径一致：内部匿名页(减去可清除页) + 联动页 + 压缩页
        let app_pages = u64::from(vm.internal_page_count).saturating_sub(u64::from(vm.purgeable_count));
        let wired_pages = u64::from(vm.wire_count);
        let compressed_pages = u64::from(vm.compressor_page_count);
        app_pages
            .saturating_add(wired_pages)
            .saturating_add(compressed_pages)
            .saturating_mul(page_size)
            .min(total_bytes)
    } else {
        0
    };

    let swap_used_bytes = query_mac_swap_used();
    RawMemorySample {
        total_bytes,
        used_bytes,
        swap_used_bytes,
    }
}

fn query_mac_swap_used() -> u64 {
    let Ok(c_name) = CString::new("vm.swapusage") else {
        return 0;
    };
    let mut swap = MaybeUninit::<libc::xsw_usage>::uninit();
    let mut len = std::mem::size_of::<libc::xsw_usage>();
    // SAFETY: swap 为合法未初始化 xsw_usage 缓冲区。
    let rc = unsafe {
        libc::sysctlbyname(
            c_name.as_ptr(),
            swap.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return 0;
    }
    // SAFETY: sysctlbyname 返回 0 后 swap 已初始化。
    let swap = unsafe { swap.assume_init() };
    swap.xsu_used
}

fn query_mac_network() -> RawNetSample {
    let mut ifaddrs: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: 系统调用分配链表并写入 ifaddrs。
    if unsafe { libc::getifaddrs(&mut ifaddrs) } != 0 || ifaddrs.is_null() {
        return RawNetSample::default();
    }

    let mut rx_bytes = 0u64;
    let mut tx_bytes = 0u64;
    let mut best_if = String::new();
    let mut best_traffic = 0u64;

    let mut cur = ifaddrs;
    while !cur.is_null() {
        // SAFETY: 遍历内核返回的有效链表节点。
        let ifa = unsafe { &*cur };
        if !ifa.ifa_addr.is_null() && !ifa.ifa_data.is_null() && !ifa.ifa_name.is_null() {
            let sa_family = i32::from(unsafe { (*ifa.ifa_addr).sa_family });
            let is_up = (ifa.ifa_flags & (libc::IFF_UP as u32)) != 0;
            let is_loopback = (ifa.ifa_flags & (libc::IFF_LOOPBACK as u32)) != 0;
            if sa_family == libc::AF_LINK && is_up && !is_loopback {
                let name = unsafe { std::ffi::CStr::from_ptr(ifa.ifa_name) }
                    .to_string_lossy()
                    .into_owned();
                if name.starts_with("en") || name.starts_with("bridge") {
                    let data = unsafe { &*(ifa.ifa_data.cast::<libc::if_data>()) };
                    let ib = u64::from(data.ifi_ibytes);
                    let ob = u64::from(data.ifi_obytes);
                    rx_bytes = rx_bytes.saturating_add(ib);
                    tx_bytes = tx_bytes.saturating_add(ob);
                    let sum = ib.saturating_add(ob);
                    if sum >= best_traffic {
                        best_traffic = sum;
                        best_if = if name == "en0" {
                            "Wi-Fi / en0".to_string()
                        } else {
                            name
                        };
                    }
                }
            }
        }
        cur = ifa.ifa_next;
    }

    // SAFETY: 成对释放 getifaddrs 分配的链表。
    unsafe { libc::freeifaddrs(ifaddrs) };

    RawNetSample {
        rx_bytes,
        tx_bytes,
        interface_name: if best_if.is_empty() {
            "网络".to_string()
        } else {
            best_if
        },
    }
}

fn query_mac_processes() -> Vec<RawProcessSample> {
    let mut tb = MachTimebaseInfo { numer: 1, denom: 1 };
    // SAFETY: 读取当前 CPU 架构 Mach 时间基准（Apple Silicon 必须换算）。
    unsafe {
        mach_timebase_info(&mut tb);
    }
    let numer = u128::from(tb.numer.max(1));
    let denom = u128::from(tb.denom.max(1));

    // SAFETY: 先传空指针获取进程数估计。
    let byte_count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if byte_count <= 0 {
        return Vec::new();
    }
    let cap = (byte_count as usize) + 64;
    let mut pids = vec![0i32; cap];
    let buf_bytes = (pids.len() * std::mem::size_of::<i32>()) as libc::c_int;
    // SAFETY: pids 缓冲区大小与 buf_bytes 一致。
    let filled = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), buf_bytes) };
    if filled <= 0 {
        return Vec::new();
    }

    let mut out = Vec::with_capacity(filled as usize);
    let task_info_size = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
    let mut name_buf = [0u8; 256];

    for &pid in pids.iter().take(filled as usize) {
        if pid <= 0 {
            continue;
        }
        let mut info = MaybeUninit::<libc::proc_taskinfo>::uninit();
        // SAFETY: 读取单进程只读内存与累计 CPU 时间片。
        let res = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTASKINFO,
                0,
                info.as_mut_ptr().cast(),
                task_info_size,
            )
        };
        if res != task_info_size {
            continue;
        }
        // SAFETY: 返回字节数等于 proc_taskinfo 长度，已完全初始化。
        let info = unsafe { info.assume_init() };

        name_buf.fill(0);
        // SAFETY: 读取进程短名称至定长缓冲区。
        let nlen = unsafe {
            libc::proc_name(
                pid,
                name_buf.as_mut_ptr().cast(),
                name_buf.len() as u32,
            )
        };
        if nlen <= 0 {
            continue;
        }
        let end = name_buf
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(name_buf.len());
        let name = String::from_utf8_lossy(&name_buf[..end]).trim().to_string();
        if name.is_empty() {
            continue;
        }

        let total_mach = u128::from(info.pti_total_user).saturating_add(u128::from(info.pti_total_system));
        let cpu_time_ns = ((total_mach * numer) / denom) as u64;
        let executable_path = resolve_mac_process_icon_path(pid);

        out.push(RawProcessSample {
            pid: pid as u32,
            name,
            memory_bytes: info.pti_resident_size,
            cpu_time_ns,
            executable_path,
        });
    }

    out
}

/// 根据进程 PID 解析其可执行文件路径；若属于 `.app` 应用程序包，则自动向上归属至 `.app` 根路径以便提取真实彩色应用图标。
fn resolve_mac_process_icon_path(pid: i32) -> Option<PathBuf> {
    let mut path_buf = [0u8; 4096];
    // SAFETY: path_buf 为有效定长字节缓冲区，长度传入 buffersize。
    let len = unsafe {
        libc::proc_pidpath(pid, path_buf.as_mut_ptr().cast(), path_buf.len() as u32)
    };
    if len <= 0 {
        return None;
    }
    let slice = &path_buf[..(len as usize).min(path_buf.len())];
    let raw = String::from_utf8_lossy(slice).trim().to_string();
    if raw.is_empty() {
        return None;
    }
    if let Some(pos) = raw.find(".app/") {
        return Some(PathBuf::from(&raw[..pos + 4]));
    }
    if raw.ends_with(".app") {
        return Some(PathBuf::from(raw));
    }
    Some(PathBuf::from(raw))
}

/// 通过 macOS `NSWorkspace::iconForFile` 提取 `.app` 或文件的真实彩色原生图标，并缩放绘制为指定尺寸 PNG 字节。
pub fn extract_icon_png(path_str: &str, size_px: u32) -> Option<Vec<u8>> {
    let trimmed = path_str.trim();
    if trimmed.is_empty() || !Path::new(trimmed).exists() {
        return None;
    }
    let dim = size_px.clamp(16, 256) as isize;

    autoreleasepool(|_| {
        let ns_path = NSString::from_str(trimmed);
        let workspace = NSWorkspace::sharedWorkspace();
        let icon = workspace.iconForFile(&ns_path);

        // SAFETY: planes 传入 null 由 AppKit 分配托管位图缓冲区，参数符合 32-bit RGBA 规范。
        let rep = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                std::ptr::null_mut(),
                dim,
                dim,
                8,
                4,
                true,
                false,
                NSCalibratedRGBColorSpace,
                dim * 4,
                32,
            )
        }?;

        let ctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&ctx));

        let dst = NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(dim as f64, dim as f64),
        );
        let src_zero = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0));
        icon.drawInRect_fromRect_operation_fraction(
            dst,
            src_zero,
            NSCompositingOperation::Copy,
            1.0,
        );
        ctx.flushGraphics();
        NSGraphicsContext::restoreGraphicsState_class();

        let empty_props = NSDictionary::new();
        // SAFETY: PNG 编码无需额外属性，空字典有效。
        let png_data = unsafe {
            rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &empty_props)
        }?;
        let bytes = png_data.to_vec();
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(bytes)
        } else {
            None
        }
    })
}

/// 在 macOS 主线程为运行中的应用设置 Dock 程序坞图标（使命令行直跑与 `.app` 打包呈现完全一致的水豚图标）。
pub fn set_macos_dock_icon(png_bytes: &[u8]) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    autoreleasepool(|_| {
        let data = NSData::with_bytes(png_bytes);
        let Some(img) = NSImage::initWithData(NSImage::alloc(), &data) else {
            return;
        };
        let app = NSApplication::sharedApplication(mtm);
        // SAFETY: 在主线程传入有效 NSImage 设置本应用 Dock 图标。
        unsafe {
            app.setApplicationIconImage(Some(&img));
        }
    });
}

/// 切换 macOS 应用激活策略：`accessory = true` 时隐藏程序坞图标仅保留菜单栏托盘；`false` 时恢复常规桌面应用并置前。
pub fn set_macos_activation_policy(accessory: bool) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let policy = if accessory {
        NSApplicationActivationPolicy::Accessory
    } else {
        NSApplicationActivationPolicy::Regular
    };
    app.setActivationPolicy(policy);
}

/// 将处于菜单栏模式或后台的 macOS 应用激活到最前，使悬浮卡或主窗口立即获得键盘与失焦焦点。
#[allow(deprecated)]
pub fn activate_macos_app() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    app.activateIgnoringOtherApps(true);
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

    #[test]
    fn extract_icon_png_returns_valid_png_for_system_app() {
        let candidate = [
            "/System/Applications/Calculator.app",
            "/System/Library/CoreServices/Finder.app",
            "/Applications/Safari.app",
        ]
        .into_iter()
        .find(|p| Path::new(p).exists())
        .expect("at least one built-in macOS app exists");

        let png = extract_icon_png(candidate, 64).expect("extracted icon PNG");
        assert!(png.len() > 200);
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    }
}
