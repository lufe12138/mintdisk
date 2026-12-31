use std::io::Cursor;
use tao::dpi::{PhysicalPosition, PhysicalSize};
use tray_icon::menu::{Menu, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon as TrayIconImage, Rect as TrayRect, TrayIcon, TrayIconBuilder};

pub const MENU_ID_TOGGLE_STATUS: &str = "mintdisk.tray.toggle_status";
pub const MENU_ID_OPEN_MAIN: &str = "mintdisk.tray.open_main";
pub const MENU_ID_QUIT: &str = "mintdisk.tray.quit";

pub const POPOVER_LOGICAL_WIDTH: f64 = 368.0;
pub const POPOVER_LOGICAL_HEIGHT: f64 = 504.0;

#[cfg(target_os = "macos")]
const TRAY_ICON_PNG: &[u8] = include_bytes!("../ui/tray-mac-template.png");
#[cfg(not(target_os = "macos"))]
const TRAY_ICON_PNG: &[u8] = include_bytes!("../ui/tray-win.png");

/// 固定 Windows 托盘图标 GUID，避免版本更新后 Windows 忘记用户固定的托盘可见设置。
#[cfg(target_os = "windows")]
const WINDOWS_TRAY_GUID: u128 = 0x7A4F_1D68_92C3_4E5B_8B74_3C9E_2A8F_5D11;

/// 创建 MintDisk 原生系统托盘图标与极简右键菜单。
/// - 左键单击：弹出/收起实时系统状态悬浮卡（不触发右键菜单）
/// - 右键单击：弹出原生系统菜单（显示系统状态 / 打开主窗口 / 彻底退出）
pub fn build_tray_icon() -> Result<TrayIcon, String> {
    let icon = load_tray_icon_image().ok_or_else(|| "解码托盘图标资源失败".to_string())?;

    let menu = Menu::new();
    let toggle_item = MenuItem::with_id(MENU_ID_TOGGLE_STATUS, "显示系统状态", true, None);
    let open_item = MenuItem::with_id(MENU_ID_OPEN_MAIN, "打开 MintDisk 主窗口", true, None);
    let quit_item = MenuItem::with_id(MENU_ID_QUIT, "彻底退出 MintDisk", true, None);

    menu.append_items(&[
        &toggle_item,
        &open_item,
        &PredefinedMenuItem::separator(),
        &quit_item,
    ])
    .map_err(|err| format!("构建托盘右键菜单失败: {err}"))?;

    let builder = TrayIconBuilder::new()
        .with_id("mintdisk-status-tray")
        .with_menu(Box::new(menu))
        .with_tooltip("MintDisk — 单击查看实时系统状态")
        .with_menu_on_left_click(false)
        .with_menu_on_right_click(true);

    #[cfg(target_os = "macos")]
    let builder = builder
        .with_icon_templated(icon)
        .with_autosave_name("io.github.lufe12138.mintdisk.tray");

    #[cfg(target_os = "windows")]
    let builder = builder.with_icon(icon).with_guid(WINDOWS_TRAY_GUID);

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let builder = builder.with_icon(icon);

    builder
        .build()
        .map_err(|err| format!("注册系统托盘图标失败: {err}"))
}

/// 根据托盘图标矩形与目标显示器边界，计算悬浮卡的物理左上角坐标。
/// - 托盘位于屏幕上半部（如 macOS 顶部菜单栏或 Windows 顶部任务栏）：贴图标正下方展开；
/// - 托盘位于屏幕下半部（如 Windows 底部任务栏）：贴图标正上方展开；
/// - 自动进行水平与垂直安全边界夹紧，杜绝超出多屏或窄屏边缘。
pub fn compute_popover_position(
    tray_rect: Option<TrayRect>,
    monitor_pos: PhysicalPosition<i32>,
    monitor_size: PhysicalSize<u32>,
    scale_factor: f64,
    popover_size: PhysicalSize<u32>,
) -> PhysicalPosition<i32> {
    let scale = scale_factor.max(1.0);
    let gap = (8.0 * scale).round() as i32;
    let margin = (10.0 * scale).round() as i32;

    let mon_left = monitor_pos.x;
    let mon_top = monitor_pos.y;
    let mon_w = monitor_size.width as i32;
    let mon_h = monitor_size.height as i32;
    let pop_w = popover_size.width as i32;
    let pop_h = popover_size.height as i32;

    let min_x = mon_left + margin;
    let max_x = (mon_left + mon_w - pop_w - margin).max(min_x);
    let min_y = mon_top + margin;
    let max_y = (mon_top + mon_h - pop_h - margin).max(min_y);

    let Some(rect) = tray_rect.filter(|r| r.size.width > 0 || r.size.height > 0) else {
        // 无托盘坐标兜底：macOS 贴右上角，Windows 贴右下角
        #[cfg(target_os = "macos")]
        let fallback_y = (mon_top + (34.0 * scale).round() as i32).clamp(min_y, max_y);
        #[cfg(not(target_os = "macos"))]
        let fallback_y = (mon_top + mon_h - pop_h - (56.0 * scale).round() as i32).clamp(min_y, max_y);
        return PhysicalPosition::new(max_x, fallback_y);
    };

    let tray_x = rect.position.x.round() as i32;
    let tray_y = rect.position.y.round() as i32;
    let tray_w = rect.size.width as i32;
    let tray_h = rect.size.height as i32;

    let raw_x = tray_x + tray_w / 2 - pop_w / 2;
    let x = raw_x.clamp(min_x, max_x);

    let tray_center_y = tray_y + tray_h / 2;
    let mon_mid_y = mon_top + mon_h / 2;
    let raw_y = if tray_center_y <= mon_mid_y {
        tray_y + tray_h + gap
    } else {
        tray_y - pop_h - gap
    };
    let y = raw_y.clamp(min_y, max_y);

    PhysicalPosition::new(x, y)
}

fn load_tray_icon_image() -> Option<TrayIconImage> {
    let mut decoder = png::Decoder::new(Cursor::new(TRAY_ICON_PNG));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().ok()?;
    let buf_size = reader.output_buffer_size()?;
    let mut buf = vec![0u8; buf_size];
    let info = reader.next_frame(&mut buf).ok()?;
    let bytes = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => bytes.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            let (chunks, _) = bytes.as_chunks::<3>();
            for chunk in chunks {
                out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
            out
        }
        _ => return None,
    };
    TrayIconImage::from_rgba(rgba, info.width, info.height).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tray_icon::dpi as tray_dpi;

    #[test]
    fn positions_below_macos_top_menu_bar_and_clamps_right_edge() {
        // 3024x1964 Retina 2x 屏幕，托盘图标靠右 (x=2860, y=0, 44x48)
        let tray = TrayRect {
            position: tray_dpi::PhysicalPosition::new(2860.0, 0.0),
            size: tray_dpi::PhysicalSize::new(44, 48),
        };
        let pos = compute_popover_position(
            Some(tray),
            PhysicalPosition::new(0, 0),
            PhysicalSize::new(3024, 1964),
            2.0,
            PhysicalSize::new(736, 1008),
        );
        // 应被夹紧在右边界内 (3024 - 736 - 20 = 2268)
        assert_eq!(pos.x, 2268);
        // 应紧贴菜单栏下方 (48 + 16 = 64)
        assert_eq!(pos.y, 64);
    }

    #[test]
    fn positions_above_windows_bottom_taskbar_and_handles_negative_multimonitor_x() {
        // 左侧副屏 (-1920, 0)，1920x1080 1x，底部任务栏托盘图标 (x=-220, y=1040, 32x40)
        // 居中坐标 raw_x = -220 + 16 - 184 = -388，在副屏右缘 max_x = -378 以内
        let tray = TrayRect {
            position: tray_dpi::PhysicalPosition::new(-220.0, 1040.0),
            size: tray_dpi::PhysicalSize::new(32, 40),
        };
        let pos = compute_popover_position(
            Some(tray),
            PhysicalPosition::new(-1920, 0),
            PhysicalSize::new(1920, 1080),
            1.0,
            PhysicalSize::new(368, 504),
        );
        assert_eq!(pos.x, -388);
        // y 紧贴任务栏上方 (1040 - 504 - 8 = 528)
        assert_eq!(pos.y, 528);

        // 更靠右缘时 (x=-80) 自动夹紧在副屏右边界 max_x = -1920 + 1920 - 368 - 10 = -378
        let right_edge_tray = TrayRect {
            position: tray_dpi::PhysicalPosition::new(-80.0, 1040.0),
            size: tray_dpi::PhysicalSize::new(32, 40),
        };
        let clamped = compute_popover_position(
            Some(right_edge_tray),
            PhysicalPosition::new(-1920, 0),
            PhysicalSize::new(1920, 1080),
            1.0,
            PhysicalSize::new(368, 504),
        );
        assert_eq!(clamped.x, -378);
        assert_eq!(clamped.y, 528);
    }
}
