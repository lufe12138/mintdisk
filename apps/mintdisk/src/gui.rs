use crate::bridge::{BackendEvent, BridgeState, FrontendCommand};
use crate::cli::APP_VERSION;
use mintdisk_core::{AppConfig, AppLogger, AppPaths, ThemeMode, build_diagnostic_report};
use std::borrow::Cow;
use std::fs;
use std::io::Cursor;
use std::process::ExitCode;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::{Icon, Theme, WindowBuilder};
use wry::WebViewBuilder;
use wry::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use wry::http::{Request, Response, StatusCode};

const INDEX_HTML: &[u8] = include_bytes!("../ui/index.html");
const STYLES_CSS: &[u8] = include_bytes!("../ui/styles.css");
const APP_JS: &[u8] = include_bytes!("../ui/app.js");
const UI_LOGO_PNG: &[u8] = include_bytes!("../ui/logo.png");
const CAPYBARA_DARK_PNG: &[u8] = include_bytes!("../ui/capybara-dark.png");
const CAPYBARA_LIGHT_PNG: &[u8] = include_bytes!("../ui/capybara-light.png");
#[cfg(target_os = "macos")]
const MAC_DOCK_ICON_PNG: &[u8] = include_bytes!("../../../assets/logo/mintdisk-icon-1024.png");

enum UserEvent {
    IpcRaw(String),
    Emit(Box<BackendEvent>),
}

pub fn run_gui(paths: AppPaths, logger: AppLogger, config: AppConfig) -> ExitCode {
    #[cfg(target_os = "windows")]
    mintdisk_platform_win::detach_console_if_owned();

    logger.info("gui", &format!("启动 MintDisk {APP_VERSION} 桌面界面"));

    let initial_theme = match config.theme {
        ThemeMode::Light => Some(Theme::Light),
        ThemeMode::Dark => Some(Theme::Dark),
        ThemeMode::System => None,
    };
    let initial_bg: (u8, u8, u8, u8) = match config.theme {
        ThemeMode::Light => (244, 242, 238, 255),
        ThemeMode::Dark | ThemeMode::System => (53, 35, 22, 255),
    };
    #[cfg(target_os = "windows")]
    let initial_dark_mode = !matches!(config.theme, ThemeMode::Light);

    let state = BridgeState::new(paths, logger.clone(), config);
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    #[cfg(target_os = "macos")]
    mintdisk_platform_mac::set_macos_dock_icon(MAC_DOCK_ICON_PNG);

    let window_icon = load_embedded_window_icon();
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

    let window = match window_builder.build(&event_loop) {
        Ok(w) => w,
        Err(err) => {
            logger.error("gui", &format!("创建主窗口失败: {err}"));
            eprintln!("创建主窗口失败: {err}");
            return ExitCode::FAILURE;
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
            let _ = ipc_proxy.send_event(UserEvent::IpcRaw(req.into_body()));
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
            logger.error("gui", &format!("初始化 WebView 失败: {err}"));
            eprintln!("初始化 WebView 失败: {err}");
            return ExitCode::FAILURE;
        }
    };

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                // 关窗即立刻取消一切扫描线程并彻底退出（0 MB / 0% CPU 零后台常驻）
                state.cancel_active();
                state.logger.info("gui", "主窗口关闭，彻底退出进程");
                *control_flow = ControlFlow::Exit;
            }
            Event::UserEvent(UserEvent::Emit(backend_event)) => {
                push_event_to_webview(&webview, &backend_event, &state.logger);
            }
            Event::UserEvent(UserEvent::IpcRaw(raw_json)) => {
                match serde_json::from_str::<FrontendCommand>(&raw_json) {
                    Ok(FrontendCommand::PickFolder { target_field }) => {
                        if let Some(picked) =
                            rfd::FileDialog::new().set_parent(&window).pick_folder()
                        {
                            let evt = BackendEvent::FolderPicked {
                                target_field,
                                path: picked.display().to_string(),
                            };
                            push_event_to_webview(&webview, &evt, &state.logger);
                        }
                    }
                    Ok(FrontendCommand::ExportDiagnostics) => {
                        if let Some(dest) = rfd::FileDialog::new()
                            .set_parent(&window)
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
                            push_event_to_webview(&webview, &evt, &state.logger);
                        }
                    }
                    Ok(FrontendCommand::StartWindowDrag) => {
                        let _ = window.drag_window();
                    }
                    Ok(FrontendCommand::SyncWindowTheme {
                        effective,
                        titlebar_bg,
                        titlebar_fg,
                    }) => {
                        let next_theme = match effective.as_str() {
                            "light" => Some(Theme::Light),
                            "dark" => Some(Theme::Dark),
                            _ => None,
                        };
                        window.set_theme(next_theme);
                        #[cfg(target_os = "windows")]
                        {
                            use tao::platform::windows::WindowExtWindows;
                            let is_dark = effective != "light";
                            let bg_rgb = titlebar_bg.as_deref().and_then(parse_hex_rgb);
                            let fg_rgb = titlebar_fg.as_deref().and_then(parse_hex_rgb);
                            mintdisk_platform_win::apply_window_titlebar_style(
                                window.hwnd(),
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
                    Ok(cmd) => {
                        let emit_proxy = proxy.clone();
                        state.handle_background_command(cmd, move |evt| {
                            let _ = emit_proxy.send_event(UserEvent::Emit(Box::new(evt)));
                        });
                    }
                    Err(err) => {
                        state
                            .logger
                            .error("ipc", &format!("解析前端消息失败: {err}"));
                        let evt = BackendEvent::ActionError {
                            scope: "global".to_string(),
                            message: format!("前后端消息格式异常: {err}"),
                        };
                        push_event_to_webview(&webview, &evt, &state.logger);
                    }
                }
            }
            _ => {}
        }
    });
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
