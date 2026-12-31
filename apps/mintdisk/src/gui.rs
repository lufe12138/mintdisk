use crate::bridge::{BackendEvent, BridgeState, FrontendCommand};
use crate::cli::APP_VERSION;
use crate::tray::{
    MENU_ID_OPEN_MAIN, MENU_ID_QUIT, MENU_ID_TOGGLE_STATUS, POPOVER_LOGICAL_HEIGHT,
    POPOVER_LOGICAL_WIDTH, build_tray_icon, compute_popover_position,
};
use mintdisk_core::{AppConfig, AppLogger, AppPaths, ThemeMode, build_diagnostic_report};
use std::borrow::Cow;
use std::fs;
use std::io::Cursor;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::monitor::MonitorHandle;
use tao::window::{Icon, Theme, Window, WindowBuilder};
use tray_icon::menu::MenuEvent;
use tray_icon::{MouseButton, MouseButtonState, Rect as TrayRect, TrayIcon, TrayIconEvent};
use wry::WebViewBuilder;
use wry::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use wry::http::{Request, Response, StatusCode};

const INDEX_HTML: &[u8] = include_bytes!("../ui/index.html");
const STYLES_CSS: &[u8] = include_bytes!("../ui/styles.css");
const APP_JS: &[u8] = include_bytes!("../ui/app.js");
const POPOVER_HTML: &[u8] = include_bytes!("../ui/popover.html");
const POPOVER_CSS: &[u8] = include_bytes!("../ui/popover.css");
const POPOVER_JS: &[u8] = include_bytes!("../ui/popover.js");
const UI_LOGO_PNG: &[u8] = include_bytes!("../ui/logo.png");
const CAPYBARA_DARK_PNG: &[u8] = include_bytes!("../ui/capybara-dark.png");
const CAPYBARA_LIGHT_PNG: &[u8] = include_bytes!("../ui/capybara-light.png");
#[cfg(target_os = "macos")]
const MAC_DOCK_ICON_PNG: &[u8] = include_bytes!("../../../assets/logo/mintdisk-icon-1024.png");

/// 防止单击托盘图标收起悬浮卡时，先触发失焦关闭又立刻重新打开的防抖窗口。
const POPOVER_REOPEN_GUARD: Duration = Duration::from_millis(280);
/// 悬浮卡刚创建展示时忽略系统短暂焦点切换的宽限窗口。
const POPOVER_OPEN_BLUR_GRACE: Duration = Duration::from_millis(240);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WindowTarget {
    Main,
    Popover,
}

enum UserEvent {
    IpcRaw(WindowTarget, String),
    Emit(WindowTarget, Box<BackendEvent>),
    TrayIcon(TrayIconEvent),
    TrayMenu(MenuEvent),
    ExitApp,
}

struct MainWindowHost {
    window: Window,
    webview: wry::WebView,
}

struct PopoverHost {
    window: Window,
    webview: wry::WebView,
    opened_at: Instant,
}

pub fn run_gui(paths: AppPaths, logger: AppLogger, config: AppConfig) -> ExitCode {
    #[cfg(target_os = "windows")]
    mintdisk_platform_win::detach_console_if_owned();

    logger.info("gui", &format!("启动 MintDisk {APP_VERSION} 桌面界面"));

    let state = BridgeState::new(paths, logger.clone(), config);
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    // 将原生托盘点击与右键菜单事件直接转发给 tao 主事件循环（零后台轮询线程）
    let tray_proxy = proxy.clone();
    TrayIconEvent::set_event_handler(Some(move |event| {
        let _ = tray_proxy.send_event(UserEvent::TrayIcon(event));
    }));
    let menu_proxy = proxy.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |event| {
        let _ = menu_proxy.send_event(UserEvent::TrayMenu(event));
    })));

    #[cfg(target_os = "macos")]
    mintdisk_platform_mac::set_macos_dock_icon(MAC_DOCK_ICON_PNG);

    let window_icon = load_embedded_window_icon();
    let mut main_host = build_main_window(&event_loop, &state, &proxy, window_icon.clone());
    if main_host.is_none() {
        return ExitCode::FAILURE;
    }

    let mut tray_icon: Option<TrayIcon> = None;
    let mut popover_host: Option<PopoverHost> = None;
    let mut last_popover_closed_at: Option<Instant> = None;
    let mut pending_main_tab: Option<String> = None;

    event_loop.run(move |event, elwt, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            // macOS 要求事件循环启动后在主线程创建系统托盘图标，避免全屏空间兼容异常
            Event::NewEvents(StartCause::Init) => {
                if tray_icon.is_none() {
                    match build_tray_icon() {
                        Ok(icon) => {
                            tray_icon = Some(icon);
                            state.logger.info("tray", "系统托盘状态图标已就绪");
                        }
                        Err(err) => {
                            state.logger.error("tray", &err);
                        }
                    }
                }
            }
            Event::Reopen { .. } => {
                open_or_focus_main_window(
                    elwt,
                    &mut main_host,
                    &state,
                    &proxy,
                    window_icon.clone(),
                    None,
                    &mut pending_main_tab,
                );
            }
            Event::WindowEvent {
                window_id,
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if popover_host
                    .as_ref()
                    .is_some_and(|p| p.window.id() == window_id)
                {
                    close_popover(&mut popover_host, &state, &mut last_popover_closed_at);
                    return;
                }

                if main_host
                    .as_ref()
                    .is_some_and(|m| m.window.id() == window_id)
                {
                    let keep_tray = state.config.lock().unwrap().minimize_to_tray
                        && tray_icon.is_some();
                    if keep_tray {
                        // 关闭主窗口收起到系统托盘：立刻停止主窗扫描/监控并释放主 WebView 内存
                        state.cancel_active();
                        main_host = None;
                        #[cfg(target_os = "macos")]
                        mintdisk_platform_mac::set_macos_activation_policy(true);
                        state
                            .logger
                            .info("gui", "主窗口已收起到系统托盘（已释放主界面视图，闲置 0% CPU）");
                    } else {
                        quit_completely(
                            &state,
                            &mut popover_host,
                            &mut main_host,
                            &mut tray_icon,
                            control_flow,
                        );
                    }
                }
            }
            Event::WindowEvent {
                window_id,
                event: WindowEvent::Focused(false),
                ..
            } => {
                if let Some(pop) = popover_host.as_ref()
                    && pop.window.id() == window_id
                    && pop.opened_at.elapsed() >= POPOVER_OPEN_BLUR_GRACE
                {
                    close_popover(&mut popover_host, &state, &mut last_popover_closed_at);
                }
            }
            Event::UserEvent(UserEvent::TrayIcon(TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                rect,
                ..
            })) => {
                toggle_popover(
                    elwt,
                    &mut popover_host,
                    &state,
                    &proxy,
                    Some(rect),
                    &mut last_popover_closed_at,
                );
            }
            Event::UserEvent(UserEvent::TrayMenu(menu_evt)) => {
                match menu_evt.id().as_ref() {
                    MENU_ID_TOGGLE_STATUS => {
                        let rect = tray_icon.as_ref().and_then(|t| t.rect());
                        toggle_popover(
                            elwt,
                            &mut popover_host,
                            &state,
                            &proxy,
                            rect,
                            &mut last_popover_closed_at,
                        );
                    }
                    MENU_ID_OPEN_MAIN => {
                        close_popover(&mut popover_host, &state, &mut last_popover_closed_at);
                        open_or_focus_main_window(
                            elwt,
                            &mut main_host,
                            &state,
                            &proxy,
                            window_icon.clone(),
                            None,
                            &mut pending_main_tab,
                        );
                    }
                    MENU_ID_QUIT => {
                        quit_completely(
                            &state,
                            &mut popover_host,
                            &mut main_host,
                            &mut tray_icon,
                            control_flow,
                        );
                    }
                    _ => {}
                }
            }
            Event::UserEvent(UserEvent::ExitApp) => {
                quit_completely(
                    &state,
                    &mut popover_host,
                    &mut main_host,
                    &mut tray_icon,
                    control_flow,
                );
            }
            Event::UserEvent(UserEvent::Emit(target, backend_event)) => match target {
                WindowTarget::Main => {
                    if let Some(host) = main_host.as_ref() {
                        push_event_to_webview(&host.webview, &backend_event, &state.logger);
                    }
                }
                WindowTarget::Popover => {
                    if let Some(host) = popover_host.as_ref() {
                        push_event_to_webview(&host.webview, &backend_event, &state.logger);
                    }
                }
            },
            Event::UserEvent(UserEvent::IpcRaw(target, raw_json)) => {
                match serde_json::from_str::<FrontendCommand>(&raw_json) {
                    Ok(FrontendCommand::InitPopover) => {
                        if let Some(host) = popover_host.as_ref() {
                            let cfg = state.config.lock().unwrap().clone();
                            let init_evt = BackendEvent::PopoverInit {
                                version: APP_VERSION.to_string(),
                                os: std::env::consts::OS.to_string(),
                                arch: std::env::consts::ARCH.to_string(),
                                theme: cfg.theme,
                                minimize_to_tray: cfg.minimize_to_tray,
                            };
                            push_event_to_webview(&host.webview, &init_evt, &state.logger);
                            let emit_proxy = proxy.clone();
                            state.start_popover_monitor(move |evt| {
                                let _ = emit_proxy.send_event(UserEvent::Emit(
                                    WindowTarget::Popover,
                                    Box::new(evt),
                                ));
                            });
                        }
                    }
                    Ok(FrontendCommand::ClosePopover) => {
                        close_popover(&mut popover_host, &state, &mut last_popover_closed_at);
                    }
                    Ok(FrontendCommand::OpenMainWindow { tab }) => {
                        close_popover(&mut popover_host, &state, &mut last_popover_closed_at);
                        open_or_focus_main_window(
                            elwt,
                            &mut main_host,
                            &state,
                            &proxy,
                            window_icon.clone(),
                            tab,
                            &mut pending_main_tab,
                        );
                    }
                    Ok(FrontendCommand::QuitApp) => {
                        quit_completely(
                            &state,
                            &mut popover_host,
                            &mut main_host,
                            &mut tray_icon,
                            control_flow,
                        );
                    }
                    Ok(FrontendCommand::ApplyUpdate) => {
                        let emit_proxy = proxy.clone();
                        let exit_proxy = proxy.clone();
                        state.spawn_apply_update(
                            move |evt| {
                                let _ = emit_proxy
                                    .send_event(UserEvent::Emit(WindowTarget::Main, Box::new(evt)));
                            },
                            move |delay_ms| {
                                schedule_app_exit(&exit_proxy, delay_ms);
                            },
                        );
                    }
                    Ok(FrontendCommand::SelfUninstall { remove_user_data }) => {
                        let outcome = crate::self_uninstall::perform_self_uninstall(
                            remove_user_data,
                            &state.paths,
                            &state,
                        );
                        match outcome {
                            Ok(info) => {
                                if let Some(host) = main_host.as_ref() {
                                    push_event_to_webview(
                                        &host.webview,
                                        &BackendEvent::ActionNotice {
                                            scope: "diagnostics".to_string(),
                                            message: info.message,
                                        },
                                        &state.logger,
                                    );
                                }
                                schedule_app_exit(&proxy, info.exit_delay_ms);
                            }
                            Err(err) => {
                                state.logger.error("uninstall", &err);
                                if let Some(host) = main_host.as_ref() {
                                    push_event_to_webview(
                                        &host.webview,
                                        &BackendEvent::ActionError {
                                            scope: "diagnostics".to_string(),
                                            message: err,
                                        },
                                        &state.logger,
                                    );
                                }
                            }
                        }
                    }
                    Ok(FrontendCommand::PickFolder { target_field }) => {
                        if let Some(host) = main_host.as_ref()
                            && let Some(picked) =
                                rfd::FileDialog::new().set_parent(&host.window).pick_folder()
                        {
                            let evt = BackendEvent::FolderPicked {
                                target_field,
                                path: picked.display().to_string(),
                            };
                            push_event_to_webview(&host.webview, &evt, &state.logger);
                        }
                    }
                    Ok(FrontendCommand::ExportDiagnostics) => {
                        if let Some(host) = main_host.as_ref()
                            && let Some(dest) = rfd::FileDialog::new()
                                .set_parent(&host.window)
                                .set_file_name("mintdisk-diagnostics.txt")
                                .save_file()
                        {
                            let cfg = state.config.lock().unwrap().clone();
                            let content =
                                build_diagnostic_report(&state.paths, &cfg, APP_VERSION, 200);
                            let evt = match fs::write(&dest, content) {
                                Ok(()) => BackendEvent::ExportDone {
                                    path: dest.display().to_string(),
                                },
                                Err(err) => BackendEvent::ActionError {
                                    scope: "diagnostics".to_string(),
                                    message: format!("导出诊断报告失败: {err}"),
                                },
                            };
                            push_event_to_webview(&host.webview, &evt, &state.logger);
                        }
                    }
                    Ok(FrontendCommand::StartWindowDrag) => {
                        if let Some(host) = main_host.as_ref() {
                            let _ = host.window.drag_window();
                        }
                    }
                    Ok(FrontendCommand::SyncWindowTheme {
                        effective,
                        titlebar_bg,
                        titlebar_fg,
                    }) => {
                        if let Some(host) = main_host.as_ref() {
                            let next_theme = match effective.as_str() {
                                "light" => Some(Theme::Light),
                                "dark" => Some(Theme::Dark),
                                _ => None,
                            };
                            host.window.set_theme(next_theme);
                            #[cfg(target_os = "windows")]
                            {
                                use tao::platform::windows::WindowExtWindows;
                                let is_dark = effective != "light";
                                let bg_rgb = titlebar_bg.as_deref().and_then(parse_hex_rgb);
                                let fg_rgb = titlebar_fg.as_deref().and_then(parse_hex_rgb);
                                mintdisk_platform_win::apply_window_titlebar_style(
                                    host.window.hwnd(),
                                    is_dark,
                                    bg_rgb,
                                    fg_rgb,
                                );
                            }
                            #[cfg(not(target_os = "windows"))]
                            {
                                let _ = (titlebar_bg, titlebar_fg);
                            }
                        }
                    }
                    Ok(cmd) => {
                        let is_main_init = matches!(cmd, FrontendCommand::Init)
                            && target == WindowTarget::Main;
                        let emit_proxy = proxy.clone();
                        state.handle_background_command(cmd, move |evt| {
                            let _ = emit_proxy.send_event(UserEvent::Emit(target, Box::new(evt)));
                        });
                        if is_main_init
                            && let Some(tab) = pending_main_tab.take()
                            && let Some(host) = main_host.as_ref()
                        {
                            push_event_to_webview(
                                &host.webview,
                                &BackendEvent::SwitchTab { tab },
                                &state.logger,
                            );
                        }
                    }
                    Err(err) => {
                        state
                            .logger
                            .error("ipc", &format!("解析前端消息失败: {err}"));
                        let evt = BackendEvent::ActionError {
                            scope: "global".to_string(),
                            message: format!("前后端消息格式异常: {err}"),
                        };
                        if target == WindowTarget::Main
                            && let Some(host) = main_host.as_ref()
                        {
                            push_event_to_webview(&host.webview, &evt, &state.logger);
                        }
                    }
                }
            }
            _ => {}
        }
    });
}

fn build_main_window(
    elwt: &EventLoopWindowTarget<UserEvent>,
    state: &BridgeState,
    proxy: &EventLoopProxy<UserEvent>,
    window_icon: Option<Icon>,
) -> Option<MainWindowHost> {
    let theme_mode = state.config.lock().unwrap().theme;
    let initial_theme = match theme_mode {
        ThemeMode::Light => Some(Theme::Light),
        ThemeMode::Dark => Some(Theme::Dark),
        ThemeMode::System => None,
    };
    let initial_bg: (u8, u8, u8, u8) = match theme_mode {
        ThemeMode::Light => (244, 242, 238, 255),
        ThemeMode::Dark | ThemeMode::System => (53, 35, 22, 255),
    };
    #[cfg(target_os = "windows")]
    let initial_dark_mode = !matches!(theme_mode, ThemeMode::Light);

    let window_builder = WindowBuilder::new()
        .with_title("MintDisk")
        .with_window_icon(window_icon.clone())
        .with_theme(initial_theme)
        .with_inner_size(LogicalSize::new(1180.0, 760.0))
        .with_min_inner_size(LogicalSize::new(940.0, 620.0));

    #[cfg(target_os = "windows")]
    let window_builder = {
        use tao::platform::windows::WindowBuilderExtWindows;
        window_builder.with_taskbar_icon(window_icon)
    };

    #[cfg(target_os = "macos")]
    let window_builder = {
        use tao::dpi::LogicalPosition;
        use tao::platform::macos::WindowBuilderExtMacOS;
        window_builder
            .with_titlebar_transparent(true)
            .with_title_hidden(true)
            .with_fullsize_content_view(true)
            .with_traffic_light_inset(LogicalPosition::new(18.0, 22.0))
    };

    let window = match window_builder.build(elwt) {
        Ok(w) => w,
        Err(err) => {
            state.logger.error("gui", &format!("创建主窗口失败: {err}"));
            eprintln!("创建主窗口失败: {err}");
            return None;
        }
    };

    #[cfg(target_os = "windows")]
    {
        use tao::platform::windows::WindowExtWindows;
        let initial_fg = if initial_dark_mode {
            (200, 190, 174)
        } else {
            (83, 74, 65)
        };
        mintdisk_platform_win::apply_window_titlebar_style(
            window.hwnd(),
            initial_dark_mode,
            Some((initial_bg.0, initial_bg.1, initial_bg.2)),
            Some(initial_fg),
        );
    }

    let ipc_proxy = proxy.clone();
    let proto_state = state.clone();
    let builder = WebViewBuilder::new()
        .with_background_color(initial_bg)
        .with_custom_protocol("mintdisk".into(), move |_id, req| {
            serve_embedded_asset(req, &proto_state)
        })
        .with_url("mintdisk://localhost/")
        .with_ipc_handler(move |req| {
            let _ = ipc_proxy.send_event(UserEvent::IpcRaw(WindowTarget::Main, req.into_body()));
        });

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    let webview_res = builder.build(&window);

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let webview_res = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        match window.default_vbox() {
            Some(vbox) => builder.build_gtk(vbox),
            None => Err(wry::Error::Message("无法获取 GTK 容器".to_string())),
        }
    };

    let webview = match webview_res {
        Ok(wv) => wv,
        Err(err) => {
            state
                .logger
                .error("gui", &format!("初始化主窗口 WebView 失败: {err}"));
            eprintln!("初始化 WebView 失败: {err}");
            return None;
        }
    };

    Some(MainWindowHost { window, webview })
}

fn open_or_focus_main_window(
    elwt: &EventLoopWindowTarget<UserEvent>,
    main_host: &mut Option<MainWindowHost>,
    state: &BridgeState,
    proxy: &EventLoopProxy<UserEvent>,
    window_icon: Option<Icon>,
    target_tab: Option<String>,
    pending_main_tab: &mut Option<String>,
) {
    #[cfg(target_os = "macos")]
    {
        mintdisk_platform_mac::set_macos_activation_policy(false);
        mintdisk_platform_mac::set_macos_dock_icon(MAC_DOCK_ICON_PNG);
    }

    if let Some(host) = main_host.as_ref() {
        host.window.set_minimized(false);
        host.window.set_visible(true);
        #[cfg(target_os = "macos")]
        mintdisk_platform_mac::activate_macos_app();
        host.window.set_focus();
        if let Some(tab) = target_tab {
            push_event_to_webview(
                &host.webview,
                &BackendEvent::SwitchTab { tab },
                &state.logger,
            );
        }
        return;
    }

    *pending_main_tab = target_tab;
    *main_host = build_main_window(elwt, state, proxy, window_icon);
    if let Some(host) = main_host.as_ref() {
        #[cfg(target_os = "macos")]
        mintdisk_platform_mac::activate_macos_app();
        host.window.set_focus();
    }
}

fn toggle_popover(
    elwt: &EventLoopWindowTarget<UserEvent>,
    popover_host: &mut Option<PopoverHost>,
    state: &BridgeState,
    proxy: &EventLoopProxy<UserEvent>,
    tray_rect: Option<TrayRect>,
    last_popover_closed_at: &mut Option<Instant>,
) {
    if popover_host.is_some() {
        close_popover(popover_host, state, last_popover_closed_at);
        return;
    }
    if last_popover_closed_at
        .is_some_and(|closed| closed.elapsed() < POPOVER_REOPEN_GUARD)
    {
        return;
    }
    *popover_host = build_popover_window(elwt, state, proxy, tray_rect);
}

fn close_popover(
    popover_host: &mut Option<PopoverHost>,
    state: &BridgeState,
    last_popover_closed_at: &mut Option<Instant>,
) {
    if popover_host.take().is_some() {
        // 收起瞬间立刻终止硬件采样线程并释放悬浮卡 WebView（闲置 0% CPU）
        state.stop_popover_monitor();
        *last_popover_closed_at = Some(Instant::now());
    }
}

fn build_popover_window(
    elwt: &EventLoopWindowTarget<UserEvent>,
    state: &BridgeState,
    proxy: &EventLoopProxy<UserEvent>,
    tray_rect: Option<TrayRect>,
) -> Option<PopoverHost> {
    let theme_mode = state.config.lock().unwrap().theme;
    let initial_theme = match theme_mode {
        ThemeMode::Light => Some(Theme::Light),
        ThemeMode::Dark => Some(Theme::Dark),
        ThemeMode::System => None,
    };

    let window_builder = WindowBuilder::new()
        .with_title("MintDisk 系统状态")
        .with_decorations(false)
        .with_resizable(false)
        .with_always_on_top(true)
        .with_visible_on_all_workspaces(true)
        .with_visible(false)
        .with_theme(initial_theme)
        .with_inner_size(LogicalSize::new(
            POPOVER_LOGICAL_WIDTH,
            POPOVER_LOGICAL_HEIGHT,
        ));

    #[cfg(target_os = "macos")]
    let window_builder = {
        use tao::platform::macos::WindowBuilderExtMacOS;
        window_builder.with_transparent(true).with_has_shadow(true)
    };

    #[cfg(target_os = "windows")]
    let window_builder = {
        use tao::platform::windows::WindowBuilderExtWindows;
        window_builder.with_skip_taskbar(true)
    };

    let window = match window_builder.build(elwt) {
        Ok(w) => w,
        Err(err) => {
            state
                .logger
                .error("tray", &format!("创建托盘状态悬浮卡窗口失败: {err}"));
            return None;
        }
    };

    let effective_dark = match theme_mode {
        ThemeMode::Light => false,
        ThemeMode::Dark => true,
        ThemeMode::System => !matches!(window.theme(), Theme::Light),
    };
    let effective_theme_str = if effective_dark { "dark" } else { "light" };
    let opaque_bg: (u8, u8, u8, u8) = if effective_dark {
        (36, 26, 20, 255)
    } else {
        (246, 244, 240, 255)
    };

    // 定位到托盘图标所在显示器，并按物理坐标精确贴合图标正下方（macOS）或正上方（Windows）
    let target_monitor = find_monitor_for_tray(elwt, &window, tray_rect);
    let (mon_pos, mon_size, scale_factor) = match target_monitor {
        Some(mon) => (mon.position(), mon.size(), mon.scale_factor()),
        None => (
            PhysicalPosition::new(0, 0),
            PhysicalSize::new(1440, 900),
            window.scale_factor(),
        ),
    };
    let popover_phys_size = LogicalSize::new(POPOVER_LOGICAL_WIDTH, POPOVER_LOGICAL_HEIGHT)
        .to_physical::<u32>(scale_factor);
    let pos = compute_popover_position(
        tray_rect,
        mon_pos,
        mon_size,
        scale_factor,
        popover_phys_size,
    );
    window.set_outer_position(pos);

    #[cfg(target_os = "windows")]
    {
        use tao::platform::windows::WindowExtWindows;
        mintdisk_platform_win::apply_popover_window_style(window.hwnd(), effective_dark);
    }

    let ipc_proxy = proxy.clone();
    let proto_state = state.clone();
    let url = format!("mintdisk://localhost/popover.html?theme={effective_theme_str}");

    #[cfg(target_os = "macos")]
    let builder = WebViewBuilder::new()
        .with_transparent(true)
        .with_custom_protocol("mintdisk".into(), move |_id, req| {
            serve_embedded_asset(req, &proto_state)
        })
        .with_url(&url)
        .with_ipc_handler(move |req| {
            let _ =
                ipc_proxy.send_event(UserEvent::IpcRaw(WindowTarget::Popover, req.into_body()));
        });

    #[cfg(not(target_os = "macos"))]
    let builder = WebViewBuilder::new()
        .with_background_color(opaque_bg)
        .with_custom_protocol("mintdisk".into(), move |_id, req| {
            serve_embedded_asset(req, &proto_state)
        })
        .with_url(&url)
        .with_ipc_handler(move |req| {
            let _ =
                ipc_proxy.send_event(UserEvent::IpcRaw(WindowTarget::Popover, req.into_body()));
        });

    #[cfg(target_os = "macos")]
    let _ = opaque_bg;

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    let webview_res = builder.build(&window);

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let webview_res = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        match window.default_vbox() {
            Some(vbox) => builder.build_gtk(vbox),
            None => Err(wry::Error::Message("无法获取 GTK 容器".to_string())),
        }
    };

    let webview = match webview_res {
        Ok(wv) => wv,
        Err(err) => {
            state
                .logger
                .error("tray", &format!("初始化托盘悬浮卡 WebView 失败: {err}"));
            return None;
        }
    };

    window.set_visible(true);
    #[cfg(target_os = "macos")]
    mintdisk_platform_mac::activate_macos_app();
    window.set_focus();

    Some(PopoverHost {
        window,
        webview,
        opened_at: Instant::now(),
    })
}

fn find_monitor_for_tray(
    elwt: &EventLoopWindowTarget<UserEvent>,
    window: &Window,
    tray_rect: Option<TrayRect>,
) -> Option<MonitorHandle> {
    if let Some(rect) = tray_rect {
        let cx = rect.position.x.round() as i32 + (rect.size.width as i32) / 2;
        let cy = rect.position.y.round() as i32 + (rect.size.height as i32) / 2;
        for mon in elwt.available_monitors() {
            let pos = mon.position();
            let size = mon.size();
            let in_x = cx >= pos.x && cx < pos.x + size.width as i32;
            let in_y = cy >= pos.y && cy < pos.y + size.height as i32;
            if in_x && in_y {
                return Some(mon);
            }
        }
    }
    elwt.primary_monitor().or_else(|| window.current_monitor())
}

fn schedule_app_exit(proxy: &EventLoopProxy<UserEvent>, delay_ms: u64) {
    let proxy_clone = proxy.clone();
    let _ = std::thread::Builder::new()
        .name("mintdisk-graceful-exit".to_string())
        .spawn(move || {
            std::thread::sleep(Duration::from_millis(delay_ms));
            let _ = proxy_clone.send_event(UserEvent::ExitApp);
            // 若主事件循环切到后台延迟响应，350ms 后兜底退出，确保升级/卸载绝不残留文件锁
            std::thread::sleep(Duration::from_millis(350));
            std::process::exit(0);
        });
}

fn quit_completely(
    state: &BridgeState,
    popover_host: &mut Option<PopoverHost>,
    main_host: &mut Option<MainWindowHost>,
    tray_icon: &mut Option<TrayIcon>,
    control_flow: &mut ControlFlow,
) {
    state.cancel_all();
    *popover_host = None;
    *main_host = None;
    *tray_icon = None;
    state.logger.info("gui", "MintDisk 已彻底退出进程（0 MB / 0% CPU）");
    *control_flow = ControlFlow::Exit;
}

fn serve_embedded_asset(
    req: Request<Vec<u8>>,
    state: &BridgeState,
) -> Response<Cow<'static, [u8]>> {
    let path = req.uri().path();
    if let Some(key) = path.strip_prefix("/app-icon/") {
        let valid_key = !key.is_empty()
            && key.len() <= 32
            && key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if valid_key && let Some(png_bytes) = state.resolve_icon_png(key) {
            return Response::builder()
                .status(StatusCode::OK)
                .header(CONTENT_TYPE, "image/png")
                .header(CACHE_CONTROL, "public, max-age=3600")
                .body(Cow::Owned(png_bytes))
                .unwrap_or_else(|_| Response::new(Cow::Borrowed(b"Internal Error".as_slice())));
        }
        return Response::builder()
            .status(StatusCode::NO_CONTENT)
            .body(Cow::Borrowed(b"".as_slice()))
            .unwrap_or_else(|_| Response::new(Cow::Borrowed(b"".as_slice())));
    }

    let (body, content_type, status): (&'static [u8], &'static str, StatusCode) = match path {
        "/" | "/index.html" => (INDEX_HTML, "text/html; charset=utf-8", StatusCode::OK),
        "/styles.css" => (STYLES_CSS, "text/css; charset=utf-8", StatusCode::OK),
        "/app.js" => (
            APP_JS,
            "application/javascript; charset=utf-8",
            StatusCode::OK,
        ),
        "/popover.html" => (POPOVER_HTML, "text/html; charset=utf-8", StatusCode::OK),
        "/popover.css" => (POPOVER_CSS, "text/css; charset=utf-8", StatusCode::OK),
        "/popover.js" => (
            POPOVER_JS,
            "application/javascript; charset=utf-8",
            StatusCode::OK,
        ),
        "/logo.png" => (UI_LOGO_PNG, "image/png", StatusCode::OK),
        "/capybara-dark.png" => (CAPYBARA_DARK_PNG, "image/png", StatusCode::OK),
        "/capybara-light.png" => (CAPYBARA_LIGHT_PNG, "image/png", StatusCode::OK),
        _ => (b"Not Found", "text/plain; charset=utf-8", StatusCode::NOT_FOUND),
    };

    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, content_type)
        .body(Cow::Borrowed(body))
        .unwrap_or_else(|_| Response::new(Cow::Borrowed(b"Internal Error")))
}

fn load_embedded_window_icon() -> Option<Icon> {
    let mut decoder = png::Decoder::new(Cursor::new(UI_LOGO_PNG));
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
    Icon::from_rgba(rgba, info.width, info.height).ok()
}

fn push_event_to_webview(webview: &wry::WebView, event: &BackendEvent, logger: &AppLogger) {
    let Ok(json) = serde_json::to_string(event) else {
        logger.error("ipc", "序列化后端事件失败");
        return;
    };
    // 转义 Unicode 行分隔符，避免 evaluate_script 语法被特殊文件名破坏
    let safe_json = json
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    let script = format!("window.__MINTDISK_RECEIVE__ && window.__MINTDISK_RECEIVE__({safe_json});");
    if let Err(err) = webview.evaluate_script(&script) {
        logger.error("ipc", &format!("推送前端事件失败: {err}"));
    }
}

#[cfg(any(target_os = "windows", test))]
fn parse_hex_rgb(input: &str) -> Option<(u8, u8, u8)> {
    let hex = input.trim().strip_prefix('#')?;
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some((r, g, b))
}

#[cfg(test)]
mod tests {
    use super::parse_hex_rgb;

    #[test]
    fn parses_valid_hex_rgb_colors() {
        assert_eq!(parse_hex_rgb("#352316"), Some((0x35, 0x23, 0x16)));
        assert_eq!(parse_hex_rgb(" #f4f2ee "), Some((0xf4, 0xf2, 0xee)));
        assert_eq!(parse_hex_rgb("invalid"), None);
        assert_eq!(parse_hex_rgb("#fff"), None);
    }
}
