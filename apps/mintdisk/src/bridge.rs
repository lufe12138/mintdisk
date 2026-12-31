use crate::cli::APP_VERSION;
use mintdisk_analyzer::{AnalysisReport, AnalyzeOptions, LargeFileEntry, ScanProgress, analyze_directory};
use mintdisk_cleaner::{
    CleanScanReport, InstallerOptions, PurgeOptions, scan_caches, scan_installers, scan_purge,
};
use mintdisk_core::{
    AppConfig, AppLogger, AppPaths, CleanModule, DeleteMode, DiskVolumeInfo, OperationAuditLog,
    PlatformTrash, ScanCancelToken, ThemeMode, build_diagnostic_report,
};
use mintdisk_monitor::{MonitorSampler, SystemStatusSnapshot};
use mintdisk_safety::{
    DeleteBatchReport, DeleteRequest, DeleteStatus, GuardContext, PathGuard, SafeDeleter,
};
use mintdisk_uninstaller::{
    AppEntry, AppInspectReport, AppListReport, inspect_app_residuals, launch_native_uninstaller,
    list_installed_apps,
};
use mintdisk_updater::{
    DownloadProgress, DownloadedInstaller, UpdateCheckResult, UpdateStatus, check_for_updates,
    download_and_verify, launch_downloaded_installer, should_auto_check,
    validate_https_release_url,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const MAX_CHILDREN_PER_VIEW: usize = 200;
const MAX_CACHED_ICONS: usize = 512;

/// 前端发送给 Rust 后端的命令消息。
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FrontendCommand {
    Init,
    PickFolder {
        target_field: String,
    },
    StartAnalyze {
        path: String,
        top_files_limit: Option<usize>,
    },
    BrowseAnalyzeNode {
        node_id: usize,
    },
    StartPurge {
        roots: Vec<String>,
        active_project_days: u32,
        include_xcode: bool,
    },
    StartClean {
        include_installers: bool,
        include_caches: bool,
        installer_days: u32,
    },
    ListApps,
    InspectApp {
        app_id: String,
    },
    LaunchNativeUninstaller {
        app_id: String,
    },
    StartMonitor,
    StopMonitor,
    InitPopover,
    OpenMainWindow {
        #[serde(default)]
        tab: Option<String>,
    },
    ClosePopover,
    QuitApp,
    CancelScan,
    ExecuteDelete {
        scope: String,
        module: CleanModule,
        mode: DeleteMode,
        items: Vec<DeleteItemInput>,
        scan_root: Option<String>,
    },
    AddWhitelist {
        path: String,
    },
    RemoveWhitelist {
        path: String,
    },
    UpdateSettings {
        theme: ThemeMode,
        active_project_days: u32,
        old_installer_days: u32,
        #[serde(default = "default_auto_update")]
        check_updates_on_launch: bool,
        #[serde(default = "default_minimize_to_tray")]
        minimize_to_tray: bool,
    },
    CheckUpdates {
        manual: bool,
    },
    DownloadUpdate,
    InstallUpdate,
    OpenReleaseUrl {
        url: String,
    },
    LoadDiagnostics,
    ExportDiagnostics,
    RevealPath {
        path: String,
    },
    OpenLogsDir,
    OpenFdaSettings,
    StartWindowDrag,
    SyncWindowTheme {
        effective: String,
        #[serde(default)]
        titlebar_bg: Option<String>,
        #[serde(default)]
        titlebar_fg: Option<String>,
    },
}

#[derive(Debug, Deserialize)]
pub struct DeleteItemInput {
    pub path: String,
    pub expected_bytes: u64,
}

#[derive(Debug, Serialize)]
pub struct QuickTarget {
    pub label: String,
    pub path: String,
    pub kind: String,
}

/// 推送给前端界面的事件消息。
#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BackendEvent {
    InitData {
        version: String,
        os: String,
        arch: String,
        trash_label: String,
        home_dir: String,
        default_analyze_dir: String,
        default_purge_dir: String,
        data_dir: String,
        logs_dir: String,
        fda_settings_url: Option<String>,
        volumes: Vec<DiskVolumeInfo>,
        quick_targets: Vec<QuickTarget>,
        config: AppConfig,
    },
    FolderPicked {
        target_field: String,
        path: String,
    },
    AnalyzeProgress {
        progress: ScanProgress,
    },
    AnalyzeView {
        view: AnalyzeViewData,
    },
    PurgeComplete {
        report: CleanScanReport,
    },
    CleanComplete {
        report: CleanScanReport,
    },
    AppsList {
        report: AppListReport,
    },
    AppInspect {
        report: AppInspectReport,
    },
    MonitorSnapshot {
        snapshot: SystemStatusSnapshot,
    },
    PopoverInit {
        version: String,
        os: String,
        arch: String,
        theme: ThemeMode,
        minimize_to_tray: bool,
    },
    SwitchTab {
        tab: String,
    },
    ScanCancelled,
    DeleteComplete {
        scope: String,
        report: UiDeleteReport,
    },
    ConfigUpdated {
        config: AppConfig,
    },
    DiagnosticsData {
        report: String,
        app_logs: Vec<String>,
        op_logs: Vec<String>,
    },
    ExportDone {
        path: String,
    },
    UpdateCheckResult {
        result: UpdateCheckResult,
        manual: bool,
    },
    UpdateDownloadProgress {
        progress: DownloadProgress,
    },
    UpdateDownloaded {
        installer: DownloadedInstaller,
    },
    ActionNotice {
        scope: String,
        message: String,
    },
    ActionError {
        scope: String,
        message: String,
    },
}

#[derive(Debug, Serialize)]
pub struct BreadcrumbItem {
    pub id: usize,
    pub name: String,
}

#[derive(Debug, Serialize)]
pub struct DirChildItem {
    pub id: usize,
    pub name: String,
    pub path: String,
    pub physical_bytes: u64,
    pub logical_bytes: u64,
    pub file_count: u64,
    pub dir_count: u64,
    pub share_percent: f64,
    pub is_protected: bool,
}

#[derive(Debug, Serialize)]
pub struct AnalyzeViewData {
    pub root_path: String,
    pub current_node_id: usize,
    pub current_path: String,
    pub current_physical_bytes: u64,
    pub current_logical_bytes: u64,
    pub current_file_count: u64,
    pub current_dir_count: u64,
    pub breadcrumbs: Vec<BreadcrumbItem>,
    pub children: Vec<DirChildItem>,
    pub total_children_count: usize,
    pub top_files: Vec<LargeFileEntry>,
    pub total_physical_bytes: u64,
    pub total_logical_bytes: u64,
    pub total_files: u64,
    pub total_dirs: u64,
    pub hardlink_dedup_count: u64,
    pub cloud_placeholder_count: u64,
    pub skipped_symlinks: u64,
    pub access_denied_count: u64,
    pub access_denied_samples: Vec<String>,
    pub volume_total_bytes: Option<u64>,
    pub volume_used_bytes: Option<u64>,
    pub volume_available_bytes: Option<u64>,
    pub cancelled: bool,
    pub duration_ms: u64,
}

#[derive(Debug, Serialize)]
pub struct UiDeleteOutcome {
    pub path: String,
    pub status: String,
    pub reclaimed_bytes: u64,
    pub reason: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct UiDeleteReport {
    pub succeeded: usize,
    pub blocked: usize,
    pub failed: usize,
    pub reclaimed_bytes: u64,
    pub cancelled: bool,
    pub outcomes: Vec<UiDeleteOutcome>,
}

impl From<DeleteBatchReport> for UiDeleteReport {
    fn from(report: DeleteBatchReport) -> Self {
        let outcomes = report
            .outcomes
            .into_iter()
            .map(|o| UiDeleteOutcome {
                path: o.path.display().to_string(),
                status: match o.status {
                    DeleteStatus::Deleted => "deleted".to_string(),
                    DeleteStatus::Blocked => "blocked".to_string(),
                    DeleteStatus::Failed => "failed".to_string(),
                },
                reclaimed_bytes: o.reclaimed_bytes,
                reason: o.reason,
            })
            .collect();
        Self {
            succeeded: report.succeeded,
            blocked: report.blocked,
            failed: report.failed,
            reclaimed_bytes: report.reclaimed_bytes,
            cancelled: report.cancelled,
            outcomes,
        }
    }
}

/// 跨线程共享的桌面应用运行状态。
#[derive(Clone)]
pub struct BridgeState {
    pub paths: AppPaths,
    pub logger: AppLogger,
    pub audit_log: OperationAuditLog,
    pub config: Arc<Mutex<AppConfig>>,
    pub active_cancel: Arc<Mutex<Option<ScanCancelToken>>>,
    pub monitor_cancel: Arc<Mutex<Option<ScanCancelToken>>>,
    pub popover_monitor_cancel: Arc<Mutex<Option<ScanCancelToken>>>,
    pub update_cancel: Arc<Mutex<Option<ScanCancelToken>>>,
    pub last_analysis: Arc<Mutex<Option<AnalysisReport>>>,
    pub last_apps: Arc<Mutex<Vec<AppEntry>>>,
    pub last_update_check: Arc<Mutex<Option<UpdateCheckResult>>>,
    pub downloaded_installer: Arc<Mutex<Option<DownloadedInstaller>>>,
    pub icon_sources: Arc<Mutex<HashMap<String, String>>>,
    pub icon_cache: Arc<Mutex<HashMap<String, Option<Vec<u8>>>>>,
}

impl BridgeState {
    pub fn new(paths: AppPaths, logger: AppLogger, config: AppConfig) -> Self {
        let audit_log = OperationAuditLog::from_paths(&paths);
        Self {
            paths,
            logger,
            audit_log,
            config: Arc::new(Mutex::new(config)),
            active_cancel: Arc::new(Mutex::new(None)),
            monitor_cancel: Arc::new(Mutex::new(None)),
            popover_monitor_cancel: Arc::new(Mutex::new(None)),
            update_cancel: Arc::new(Mutex::new(None)),
            last_analysis: Arc::new(Mutex::new(None)),
            last_apps: Arc::new(Mutex::new(Vec::new())),
            last_update_check: Arc::new(Mutex::new(None)),
            downloaded_installer: Arc::new(Mutex::new(None)),
            icon_sources: Arc::new(Mutex::new(HashMap::new())),
            icon_cache: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// 为原生图标来源注册确定性安全键（同一应用/进程在多次刷新间 URL 恒定，彻底避免闪烁并命中缓存）。
    pub fn register_icon_source(&self, source: &str) -> Option<String> {
        let trimmed = source.trim();
        if trimmed.is_empty() {
            return None;
        }
        let key = format!("ic_{:016x}", fnv1a_64(trimmed.as_bytes()));
        let mut sources = self.icon_sources.lock().unwrap();
        if sources.len() >= MAX_CACHED_ICONS * 2 && !sources.contains_key(&key) {
            sources.clear();
        }
        sources
            .entry(key.clone())
            .or_insert_with(|| trimmed.to_string());
        Some(format!("./app-icon/{key}"))
    }

    /// 按需懒提取并缓存原生应用图标 PNG 字节（绝不接受任意外部路径参数，只读取已登记键）。
    pub fn resolve_icon_png(&self, key: &str) -> Option<Vec<u8>> {
        if let Some(cached) = self.icon_cache.lock().unwrap().get(key) {
            return cached.clone();
        }
        let source = self.icon_sources.lock().unwrap().get(key).cloned()?;
        let extracted = extract_platform_icon_png(&source);
        let mut cache = self.icon_cache.lock().unwrap();
        if cache.len() >= MAX_CACHED_ICONS {
            cache.clear();
        }
        cache.insert(key.to_string(), extracted.clone());
        extracted
    }

    /// 取消主窗口内正在运行的扫描、批量任务、主窗监控及更新下载（主窗收起到托盘时调用）。
    pub fn cancel_active(&self) {
        if let Some(token) = self.active_cancel.lock().unwrap().take() {
            token.cancel();
        }
        if let Some(token) = self.update_cancel.lock().unwrap().take() {
            token.cancel();
        }
        self.stop_monitor();
    }

    /// 彻底取消所有后台任务与全部监控线程（包括托盘悬浮卡采样），确保退出时 0 残留线程。
    pub fn cancel_all(&self) {
        self.cancel_active();
        self.stop_popover_monitor();
    }

    /// 停止主窗口「系统状态」采样线程（切离监控页或关闭主窗口时调用）。
    pub fn stop_monitor(&self) {
        if let Some(token) = self.monitor_cancel.lock().unwrap().take() {
            token.cancel();
        }
    }

    /// 启动托盘状态悬浮卡按需采样线程（仅悬浮卡可见时采样，收起立刻停止）。
    pub fn start_popover_monitor<F>(&self, emit: F)
    where
        F: Fn(BackendEvent) + Send + Sync + 'static,
    {
        self.spawn_monitor_loop(&self.popover_monitor_cancel, emit);
    }

    /// 停止托盘状态悬浮卡采样线程（悬浮卡关闭或失焦时立刻调用，确保闲置 0% CPU）。
    pub fn stop_popover_monitor(&self) {
        if let Some(token) = self.popover_monitor_cancel.lock().unwrap().take() {
            token.cancel();
        }
    }

    fn spawn_monitor_loop<F>(&self, slot: &Arc<Mutex<Option<ScanCancelToken>>>, emit: F)
    where
        F: Fn(BackendEvent) + Send + Sync + 'static,
    {
        let token = {
            let mut guard = slot.lock().unwrap();
            if let Some(prev) = guard.take() {
                prev.cancel();
            }
            let next = ScanCancelToken::new();
            *guard = Some(next.clone());
            next
        };
        let state = self.clone();
        std::thread::spawn(move || {
            let mut sampler = MonitorSampler::new();
            // 首次立即返回硬件、内存、磁盘与进程快照，350ms 后补一次差值刷新实时 CPU/网速，随后每 1.5s 增量采样
            let mut first = sampler.sample();
            if token.is_cancelled() {
                return;
            }
            attach_process_icons(&state, &mut first);
            emit(BackendEvent::MonitorSnapshot { snapshot: first });

            if !sleep_cancellable(&token, std::time::Duration::from_millis(350)) {
                return;
            }
            loop {
                if token.is_cancelled() {
                    break;
                }
                let mut snap = sampler.sample();
                if token.is_cancelled() {
                    break;
                }
                attach_process_icons(&state, &mut snap);
                emit(BackendEvent::MonitorSnapshot { snapshot: snap });
                if !sleep_cancellable(&token, std::time::Duration::from_millis(1500)) {
                    break;
                }
            }
        });
    }

    /// 启动新一轮任务并注册新的取消令牌，同时先取消上一轮残留任务。
    pub fn begin_cancellable_task(&self) -> ScanCancelToken {
        let mut guard = self.active_cancel.lock().unwrap();
        if let Some(prev) = guard.take() {
            prev.cancel();
        }
        let token = ScanCancelToken::new();
        *guard = Some(token.clone());
        token
    }

    pub fn build_init_event(&self) -> BackendEvent {
        let cfg = self.config.lock().unwrap().clone();
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        let default_analyze_dir = home.clone();
        let default_purge_dir = detect_default_code_dir(&home);
        let volumes = list_local_disk_volumes();
        let quick_targets = build_quick_targets(&home, &default_purge_dir);

        #[cfg(target_os = "macos")]
        let (trash_label, fda_settings_url) = (
            "废纸篓".to_string(),
            Some(mintdisk_platform_mac::FULL_DISK_ACCESS_SETTINGS_URL.to_string()),
        );
        #[cfg(not(target_os = "macos"))]
        let (trash_label, fda_settings_url) = ("回收站".to_string(), None);

        BackendEvent::InitData {
            version: APP_VERSION.to_string(),
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            trash_label,
            home_dir: home.display().to_string(),
            default_analyze_dir: default_analyze_dir.display().to_string(),
            default_purge_dir: default_purge_dir.display().to_string(),
            data_dir: self.paths.data_dir.display().to_string(),
            logs_dir: self.paths.logs_dir.display().to_string(),
            fda_settings_url,
            volumes,
            quick_targets,
            config: cfg,
        }
    }

    pub fn build_diagnostics_event(&self) -> BackendEvent {
        let cfg = self.config.lock().unwrap().clone();
        let report = build_diagnostic_report(&self.paths, &cfg, APP_VERSION, 120);
        let app_logs = self.logger.read_recent(120).unwrap_or_default();
        let op_logs = self.audit_log.read_recent(120).unwrap_or_default();
        BackendEvent::DiagnosticsData {
            report,
            app_logs,
            op_logs,
        }
    }

    pub fn handle_background_command<F>(&self, cmd: FrontendCommand, emit: F)
    where
        F: Fn(BackendEvent) + Send + Sync + 'static,
    {
        match cmd {
            FrontendCommand::Init => {
                emit(self.build_init_event());
                emit(self.build_diagnostics_event());
                // 启动时按需静默检查一次更新（严格遵守 24 小时冷却与开关，关窗零后台联网）
                let (enabled, last_epoch) = {
                    let cfg = self.config.lock().unwrap();
                    (cfg.check_updates_on_launch, cfg.last_update_check_epoch)
                };
                let now_epoch = current_unix_epoch_secs();
                if should_auto_check(enabled, last_epoch, now_epoch) {
                    self.spawn_update_check(false, emit);
                }
            }
            FrontendCommand::StartAnalyze {
                path,
                top_files_limit,
            } => {
                let target = PathBuf::from(path.trim());
                if path.trim().is_empty() {
                    emit(BackendEvent::ActionError {
                        scope: "analyze".to_string(),
                        message: "请先选择或输入要分析的目录路径".to_string(),
                    });
                    return;
                }
                let token = self.begin_cancellable_task();
                let state = self.clone();
                let emit = Arc::new(emit);
                let emit_progress = Arc::clone(&emit);
                std::thread::spawn(move || {
                    let options = AnalyzeOptions {
                        top_files_limit: top_files_limit.unwrap_or(100),
                        ..AnalyzeOptions::default()
                    };
                    let progress_cb = move |progress: ScanProgress| {
                        emit_progress(BackendEvent::AnalyzeProgress { progress });
                    };
                    match analyze_directory(&target, &options, Some(&token), Some(&progress_cb)) {
                        Ok(report) => {
                            let whitelist = state.config.lock().unwrap().whitelist.clone();
                            let guard = PathGuard::new(GuardContext::from_system(
                                Some(&state.paths),
                                whitelist,
                            ));
                            let view = build_analyze_view(&report, 0, &guard);
                            *state.last_analysis.lock().unwrap() = Some(report);
                            emit(BackendEvent::AnalyzeView { view });
                        }
                        Err(err) => {
                            state
                                .logger
                                .error("analyzer", &format!("磁盘分析失败: {err}"));
                            emit(BackendEvent::ActionError {
                                scope: "analyze".to_string(),
                                message: err.to_string(),
                            });
                        }
                    }
                });
            }
            FrontendCommand::BrowseAnalyzeNode { node_id } => {
                let report_guard = self.last_analysis.lock().unwrap();
                if let Some(report) = report_guard.as_ref() {
                    let whitelist = self.config.lock().unwrap().whitelist.clone();
                    let guard =
                        PathGuard::new(GuardContext::from_system(Some(&self.paths), whitelist));
                    let view = build_analyze_view(report, node_id, &guard);
                    emit(BackendEvent::AnalyzeView { view });
                }
            }
            FrontendCommand::StartPurge {
                roots,
                active_project_days,
                include_xcode,
            } => {
                let parsed_roots: Vec<PathBuf> = roots
                    .into_iter()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
                    .collect();
                if parsed_roots.is_empty() && !include_xcode {
                    emit(BackendEvent::ActionError {
                        scope: "purge".to_string(),
                        message: "请至少选择一个代码目录再开始扫描".to_string(),
                    });
                    return;
                }
                let token = self.begin_cancellable_task();
                let state = self.clone();
                std::thread::spawn(move || {
                    let whitelist = state.config.lock().unwrap().whitelist.clone();
                    let guard =
                        PathGuard::new(GuardContext::from_system(Some(&state.paths), whitelist));
                    let options = PurgeOptions {
                        roots: parsed_roots,
                        active_project_days,
                        include_xcode_derived_data: include_xcode,
                        ..PurgeOptions::default()
                    };
                    let report = scan_purge(&options, &guard, Some(&token));
                    emit(BackendEvent::PurgeComplete { report });
                });
            }
            FrontendCommand::StartClean {
                include_installers,
                include_caches,
                installer_days,
            } => {
                if !include_installers && !include_caches {
                    emit(BackendEvent::ActionError {
                        scope: "clean".to_string(),
                        message: "请至少勾选「旧安装包」或「安全缓存」其中一项".to_string(),
                    });
                    return;
                }
                let token = self.begin_cancellable_task();
                let state = self.clone();
                std::thread::spawn(move || {
                    let whitelist = state.config.lock().unwrap().whitelist.clone();
                    let guard =
                        PathGuard::new(GuardContext::from_system(Some(&state.paths), whitelist));
                    let started = Instant::now();
                    let mut merged = CleanScanReport::default();

                    if include_installers {
                        let opts = InstallerOptions::default_user_dirs(installer_days);
                        merged.merge(scan_installers(&opts, &guard, Some(&token)));
                    }
                    if include_caches && !token.is_cancelled() {
                        merged.merge(scan_caches(&guard, Some(&token)));
                    }
                    merged.finalize(started);
                    emit(BackendEvent::CleanComplete { report: merged });
                });
            }
            FrontendCommand::ListApps => {
                let token = self.begin_cancellable_task();
                let state = self.clone();
                std::thread::spawn(move || {
                    let mut report = list_installed_apps(Some(&token));
                    for app in &mut report.apps {
                        let source = app
                            .icon_path
                            .as_deref()
                            .map(str::to_string)
                            .or_else(|| app.install_path.as_ref().map(|p| p.display().to_string()));
                        if let Some(src) = source {
                            app.icon_url = state.register_icon_source(&src);
                        }
                    }
                    *state.last_apps.lock().unwrap() = report.apps.clone();
                    emit(BackendEvent::AppsList { report });
                });
            }
            FrontendCommand::InspectApp { app_id } => {
                let found = self
                    .last_apps
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|a| a.id == app_id)
                    .cloned();
                let Some(app) = found else {
                    emit(BackendEvent::ActionError {
                        scope: "uninstall".to_string(),
                        message: "未找到该应用记录，请先刷新已安装应用列表".to_string(),
                    });
                    return;
                };
                let state = self.clone();
                std::thread::spawn(move || {
                    let whitelist = state.config.lock().unwrap().whitelist.clone();
                    let guard =
                        PathGuard::new(GuardContext::from_system(Some(&state.paths), whitelist));
                    let report = inspect_app_residuals(&app, &guard, None);
                    emit(BackendEvent::AppInspect { report });
                });
            }
            FrontendCommand::LaunchNativeUninstaller { app_id } => {
                let found = self
                    .last_apps
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|a| a.id == app_id)
                    .cloned();
                let Some(app) = found else {
                    emit(BackendEvent::ActionError {
                        scope: "uninstall".to_string(),
                        message: "未找到该应用的官方卸载记录，请先刷新应用列表".to_string(),
                    });
                    return;
                };
                match launch_native_uninstaller(&app) {
                    Ok(()) => {
                        self.logger.info(
                            "uninstaller",
                            &format!("已拉起官方卸载程序: {}", app.name),
                        );
                        emit(BackendEvent::ActionNotice {
                            scope: "uninstall".to_string(),
                            message: format!(
                                "已启动「{}」官方卸载程序；卸载完成后可刷新列表，再勾选下方关联残留移入回收站。",
                                app.name
                            ),
                        });
                    }
                    Err(err) => {
                        self.logger
                            .error("uninstaller", &format!("启动官方卸载程序失败: {err}"));
                        emit(BackendEvent::ActionError {
                            scope: "uninstall".to_string(),
                            message: err,
                        });
                    }
                }
            }
            FrontendCommand::StartMonitor => {
                self.spawn_monitor_loop(&self.monitor_cancel, emit);
            }
            FrontendCommand::StopMonitor => {
                self.stop_monitor();
            }
            FrontendCommand::CancelScan => {
                self.cancel_active();
                emit(BackendEvent::ScanCancelled);
            }
            FrontendCommand::ExecuteDelete {
                scope,
                module,
                mode,
                items,
                scan_root,
            } => {
                if items.is_empty() {
                    emit(BackendEvent::ActionError {
                        scope,
                        message: "请先勾选至少一项待清理条目".to_string(),
                    });
                    return;
                }
                let token = self.begin_cancellable_task();
                let state = self.clone();
                std::thread::spawn(move || {
                    let whitelist = state.config.lock().unwrap().whitelist.clone();
                    let guard =
                        PathGuard::new(GuardContext::from_system(Some(&state.paths), whitelist));
                    let deleter = SafeDeleter::new(
                        guard,
                        default_platform_trash(),
                        state.audit_log.clone(),
                        state.logger.clone(),
                    );
                    let root_path = scan_root
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .map(PathBuf::from);
                    let requests: Vec<DeleteRequest> = items
                        .into_iter()
                        .map(|item| DeleteRequest {
                            path: PathBuf::from(item.path),
                            module,
                            mode,
                            expected_bytes: item.expected_bytes,
                            scan_root: root_path.clone(),
                        })
                        .collect();

                    let batch_report = deleter.delete_batch(&requests, Some(&token));
                    emit(BackendEvent::DeleteComplete {
                        scope,
                        report: UiDeleteReport::from(batch_report),
                    });
                    emit(state.build_diagnostics_event());
                });
            }
            FrontendCommand::AddWhitelist { path } => {
                let trimmed = path.trim();
                if trimmed.is_empty() {
                    emit(BackendEvent::ActionError {
                        scope: "whitelist".to_string(),
                        message: "请输入或选择要加入保护白名单的路径".to_string(),
                    });
                    return;
                }
                let mut cfg = self.config.lock().unwrap();
                let added = cfg.whitelist.add(PathBuf::from(trimmed));
                if !added {
                    emit(BackendEvent::ActionNotice {
                        scope: "whitelist".to_string(),
                        message: "该路径已在保护白名单中".to_string(),
                    });
                    return;
                }
                match cfg.save(&self.paths) {
                    Ok(()) => {
                        let snapshot = cfg.clone();
                        drop(cfg);
                        emit(BackendEvent::ConfigUpdated { config: snapshot });
                        emit(BackendEvent::ActionNotice {
                            scope: "whitelist".to_string(),
                            message: "已加入保护白名单并保存".to_string(),
                        });
                    }
                    Err(err) => {
                        self.logger
                            .error("config", &format!("保存白名单失败: {err}"));
                        emit(BackendEvent::ActionError {
                            scope: "whitelist".to_string(),
                            message: format!("保存白名单失败: {err}"),
                        });
                    }
                }
            }
            FrontendCommand::RemoveWhitelist { path } => {
                let mut cfg = self.config.lock().unwrap();
                cfg.whitelist.remove(Path::new(path.trim()));
                match cfg.save(&self.paths) {
                    Ok(()) => {
                        let snapshot = cfg.clone();
                        drop(cfg);
                        emit(BackendEvent::ConfigUpdated { config: snapshot });
                    }
                    Err(err) => {
                        self.logger
                            .error("config", &format!("更新白名单失败: {err}"));
                        emit(BackendEvent::ActionError {
                            scope: "whitelist".to_string(),
                            message: format!("更新白名单失败: {err}"),
                        });
                    }
                }
            }
            FrontendCommand::UpdateSettings {
                theme,
                active_project_days,
                old_installer_days,
                check_updates_on_launch,
                minimize_to_tray,
            } => {
                let mut cfg = self.config.lock().unwrap();
                cfg.theme = theme;
                cfg.active_project_days = active_project_days;
                cfg.old_installer_days = old_installer_days;
                cfg.check_updates_on_launch = check_updates_on_launch;
                cfg.minimize_to_tray = minimize_to_tray;
                match cfg.save(&self.paths) {
                    Ok(()) => {
                        let snapshot = cfg.clone();
                        drop(cfg);
                        emit(BackendEvent::ConfigUpdated { config: snapshot });
                        emit(BackendEvent::ActionNotice {
                            scope: "diagnostics".to_string(),
                            message: "偏好设置已保存".to_string(),
                        });
                    }
                    Err(err) => {
                        self.logger
                            .error("config", &format!("保存偏好设置失败: {err}"));
                        emit(BackendEvent::ActionError {
                            scope: "diagnostics".to_string(),
                            message: format!("保存偏好设置失败: {err}"),
                        });
                    }
                }
            }
            FrontendCommand::CheckUpdates { manual } => {
                self.spawn_update_check(manual, emit);
            }
            FrontendCommand::DownloadUpdate => {
                let asset_opt = self
                    .last_update_check
                    .lock()
                    .unwrap()
                    .as_ref()
                    .filter(|r| r.status == UpdateStatus::Available)
                    .and_then(|r| r.asset.clone());
                let Some(asset) = asset_opt else {
                    emit(BackendEvent::ActionError {
                        scope: "diagnostics".to_string(),
                        message: "当前没有可下载的新版本，请先点击「检查更新」".to_string(),
                    });
                    return;
                };
                let token = {
                    let mut guard = self.update_cancel.lock().unwrap();
                    if let Some(prev) = guard.take() {
                        prev.cancel();
                    }
                    let next = ScanCancelToken::new();
                    *guard = Some(next.clone());
                    next
                };
                let state = self.clone();
                let emit = Arc::new(emit);
                let emit_prog = Arc::clone(&emit);
                std::thread::spawn(move || {
                    let updates_dir = state.paths.data_dir.join("updates");
                    let progress_cb = move |progress: DownloadProgress| {
                        emit_prog(BackendEvent::UpdateDownloadProgress { progress });
                    };
                    match download_and_verify(
                        APP_VERSION,
                        &asset,
                        &updates_dir,
                        Some(&token),
                        Some(&progress_cb),
                    ) {
                        Ok(installer) => {
                            state.logger.info(
                                "updater",
                                &format!(
                                    "安装包下载并通过 SHA-256 校验: {} ({} B)",
                                    installer.path.display(),
                                    installer.size_bytes
                                ),
                            );
                            *state.downloaded_installer.lock().unwrap() = Some(installer.clone());
                            emit(BackendEvent::UpdateDownloaded { installer });
                        }
                        Err(err) => {
                            state.logger.error("updater", &format!("下载更新失败: {err}"));
                            emit(BackendEvent::ActionError {
                                scope: "diagnostics".to_string(),
                                message: format!("下载更新失败: {err}"),
                            });
                        }
                    }
                });
            }
            FrontendCommand::InstallUpdate => {
                let installer = self.downloaded_installer.lock().unwrap().clone();
                let Some(inst) = installer else {
                    emit(BackendEvent::ActionError {
                        scope: "diagnostics".to_string(),
                        message: "尚未下载并通过校验的安装包，请先点击「下载并校验」".to_string(),
                    });
                    return;
                };
                let updates_dir = self.paths.data_dir.join("updates");
                match launch_downloaded_installer(&inst.path, &updates_dir) {
                    Ok(()) => {
                        self.logger.info(
                            "updater",
                            &format!("已打开已校验安装包: {}", inst.path.display()),
                        );
                        emit(BackendEvent::ActionNotice {
                            scope: "diagnostics".to_string(),
                            message: "已打开更新安装包，请按系统安装向导完成升级（升级前可关闭 MintDisk 窗口）。".to_string(),
                        });
                    }
                    Err(err) => {
                        self.logger.error("updater", &format!("打开安装包失败: {err}"));
                        emit(BackendEvent::ActionError {
                            scope: "diagnostics".to_string(),
                            message: err.to_string(),
                        });
                    }
                }
            }
            FrontendCommand::OpenReleaseUrl { url } => {
                if let Err(err) = validate_https_release_url(&url) {
                    emit(BackendEvent::ActionError {
                        scope: "diagnostics".to_string(),
                        message: err.to_string(),
                    });
                    return;
                }
                if let Err(err) = open_external_url(&url) {
                    emit(BackendEvent::ActionError {
                        scope: "diagnostics".to_string(),
                        message: format!("打开版本说明页面失败: {err}"),
                    });
                }
            }
            FrontendCommand::LoadDiagnostics => {
                emit(self.build_diagnostics_event());
            }
            FrontendCommand::RevealPath { path } => {
                if let Err(err) = reveal_in_file_manager(Path::new(&path)) {
                    emit(BackendEvent::ActionError {
                        scope: "global".to_string(),
                        message: format!("定位文件失败: {err}"),
                    });
                }
            }
            FrontendCommand::OpenLogsDir => {
                let _ = self.paths.ensure_dirs();
                if let Err(err) = open_directory(&self.paths.logs_dir) {
                    emit(BackendEvent::ActionError {
                        scope: "diagnostics".to_string(),
                        message: format!("打开日志目录失败: {err}"),
                    });
                }
            }
            FrontendCommand::OpenFdaSettings => {
                if let Err(err) = open_fda_settings() {
                    emit(BackendEvent::ActionError {
                        scope: "global".to_string(),
                        message: format!("打开系统设置失败: {err}"),
                    });
                }
            }
            FrontendCommand::PickFolder { .. }
            | FrontendCommand::ExportDiagnostics
            | FrontendCommand::StartWindowDrag
            | FrontendCommand::SyncWindowTheme { .. }
            | FrontendCommand::InitPopover
            | FrontendCommand::OpenMainWindow { .. }
            | FrontendCommand::ClosePopover
            | FrontendCommand::QuitApp => {
                // 由主事件循环线程原生窗口直接处理
            }
        }
    }

    fn spawn_update_check<F>(&self, manual: bool, emit: F)
    where
        F: Fn(BackendEvent) + Send + Sync + 'static,
    {
        let state = self.clone();
        std::thread::spawn(move || {
            let now_epoch = current_unix_epoch_secs();
            match check_for_updates(APP_VERSION, None) {
                Ok(result) => {
                    {
                        let mut cfg = state.config.lock().unwrap();
                        cfg.last_update_check_epoch = Some(now_epoch);
                        let _ = cfg.save(&state.paths);
                    }
                    *state.last_update_check.lock().unwrap() = Some(result.clone());
                    emit(BackendEvent::UpdateCheckResult { result, manual });
                }
                Err(err) => {
                    state
                        .logger
                        .error("updater", &format!("检查更新失败: {err}"));
                    if manual {
                        emit(BackendEvent::ActionError {
                            scope: "diagnostics".to_string(),
                            message: format!("检查更新失败: {err}"),
                        });
                    }
                }
            }
        });
    }
}

fn default_auto_update() -> bool {
    true
}

fn default_minimize_to_tray() -> bool {
    true
}

fn current_unix_epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn open_external_url(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg(url).spawn()?;
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", url])
            .spawn()?;
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Command::new("xdg-open").arg(url).spawn()?;
        Ok(())
    }
}

fn build_analyze_view(
    report: &AnalysisReport,
    node_id: usize,
    guard: &PathGuard,
) -> AnalyzeViewData {
    let safe_id = if node_id < report.nodes.len() {
        node_id
    } else {
        0
    };
    let current = &report.nodes[safe_id];

    let mut breadcrumbs = Vec::new();
    let mut cursor = Some(safe_id);
    while let Some(id) = cursor {
        let node = &report.nodes[id];
        breadcrumbs.push(BreadcrumbItem {
            id: node.id,
            name: node.name.clone(),
        });
        cursor = node.parent;
    }
    breadcrumbs.reverse();

    let denom = current.total_physical_bytes.max(1) as f64;
    let children_nodes = report.children_of(safe_id);
    let total_children_count = children_nodes.len();
    let children: Vec<DirChildItem> = children_nodes
        .into_iter()
        .take(MAX_CHILDREN_PER_VIEW)
        .map(|child| {
            let child_path = report.node_path(child.id);
            let is_protected = guard.validate_path_rules(&child_path).is_err();
            DirChildItem {
                id: child.id,
                name: child.name.clone(),
                path: child_path.display().to_string(),
                physical_bytes: child.total_physical_bytes,
                logical_bytes: child.total_logical_bytes,
                file_count: child.total_file_count,
                dir_count: child.total_dir_count,
                share_percent: (child.total_physical_bytes as f64 / denom) * 100.0,
                is_protected,
            }
        })
        .collect();

    let vol = query_local_disk_volume(&report.root_path);

    AnalyzeViewData {
        root_path: report.root_path.display().to_string(),
        current_node_id: safe_id,
        current_path: report.node_path(safe_id).display().to_string(),
        current_physical_bytes: current.total_physical_bytes,
        current_logical_bytes: current.total_logical_bytes,
        current_file_count: current.total_file_count,
        current_dir_count: current.total_dir_count,
        breadcrumbs,
        children,
        total_children_count,
        top_files: report.top_files.clone(),
        total_physical_bytes: report.total_physical_bytes,
        total_logical_bytes: report.total_logical_bytes,
        total_files: report.total_files,
        total_dirs: report.total_dirs,
        hardlink_dedup_count: report.hardlink_dedup_count,
        cloud_placeholder_count: report.cloud_placeholder_count,
        skipped_symlinks: report.skipped_symlinks,
        access_denied_count: report.access_denied_count,
        access_denied_samples: report
            .access_denied_samples
            .iter()
            .map(|p| p.display().to_string())
            .collect(),
        volume_total_bytes: vol.as_ref().map(|v| v.total_bytes),
        volume_used_bytes: vol.as_ref().map(|v| v.used_bytes),
        volume_available_bytes: vol.as_ref().map(|v| v.available_bytes),
        cancelled: report.cancelled,
        duration_ms: report.duration_ms,
    }
}

fn build_quick_targets(home: &Path, code_dir: &Path) -> Vec<QuickTarget> {
    let mut targets = Vec::new();
    let mut push_unique = |label: &str, path: &Path, kind: &str| {
        if !path.is_dir() {
            return;
        }
        let path_str = path.display().to_string();
        if targets.iter().any(|t: &QuickTarget| t.path == path_str) {
            return;
        }
        targets.push(QuickTarget {
            label: label.to_string(),
            path: path_str,
            kind: kind.to_string(),
        });
    };

    push_unique("主目录", home, "home");
    if let Some(dl) = dirs::download_dir() {
        push_unique("下载目录", &dl, "downloads");
    }
    if let Some(desktop) = dirs::desktop_dir() {
        push_unique("桌面", &desktop, "desktop");
    }
    if code_dir != home {
        push_unique("代码仓库", code_dir, "code");
    }
    if let Some(docs) = dirs::document_dir() {
        push_unique("文档", &docs, "documents");
    }

    targets
}

fn attach_process_icons(state: &BridgeState, snapshot: &mut SystemStatusSnapshot) {
    for proc_item in &mut snapshot.top_processes {
        if let Some(path) = &proc_item.executable_path {
            let src = path.display().to_string();
            proc_item.icon_url = state.register_icon_source(&src);
        }
    }
}

fn extract_platform_icon_png(source: &str) -> Option<Vec<u8>> {
    #[cfg(target_os = "macos")]
    {
        mintdisk_platform_mac::extract_icon_png(source, 64)
    }
    #[cfg(target_os = "windows")]
    {
        mintdisk_platform_win::extract_icon_png(source)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = source;
        None
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn list_local_disk_volumes() -> Vec<DiskVolumeInfo> {
    #[cfg(target_os = "macos")]
    {
        mintdisk_platform_mac::list_local_volumes()
    }
    #[cfg(target_os = "windows")]
    {
        mintdisk_platform_win::list_local_volumes()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Vec::new()
    }
}

fn query_local_disk_volume(path: &Path) -> Option<DiskVolumeInfo> {
    #[cfg(target_os = "macos")]
    {
        mintdisk_platform_mac::query_disk_volume(path)
    }
    #[cfg(target_os = "windows")]
    {
        mintdisk_platform_win::query_disk_volume(path)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = path;
        None
    }
}

fn sleep_cancellable(token: &ScanCancelToken, total: std::time::Duration) -> bool {
    let step = std::time::Duration::from_millis(60);
    let mut waited = std::time::Duration::ZERO;
    while waited < total {
        if token.is_cancelled() {
            return false;
        }
        let chunk = step.min(total.saturating_sub(waited));
        std::thread::sleep(chunk);
        waited += chunk;
    }
    !token.is_cancelled()
}

fn detect_default_code_dir(home: &Path) -> PathBuf {
    for name in ["Developer", "Projects", "Code", "workspace", "src"] {
        let candidate = home.join(name);
        if candidate.is_dir() {
            return candidate;
        }
    }
    home.to_path_buf()
}

fn reveal_in_file_manager(path: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg("-R").arg(path).spawn()?;
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        Command::new("explorer.exe")
            .arg(format!("/select,{}", path.display()))
            .spawn()?;
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let parent = path.parent().unwrap_or(path);
        Command::new("xdg-open").arg(parent).spawn()?;
        Ok(())
    }
}

fn open_directory(path: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg(path).spawn()?;
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        Command::new("explorer.exe").arg(path).spawn()?;
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Command::new("xdg-open").arg(path).spawn()?;
        Ok(())
    }
}

fn open_fda_settings() -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(mintdisk_platform_mac::FULL_DISK_ACCESS_SETTINGS_URL)
            .spawn()?;
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(())
    }
}

#[cfg(target_os = "macos")]
fn default_platform_trash() -> impl PlatformTrash {
    mintdisk_platform_mac::MacTrash
}

#[cfg(target_os = "windows")]
fn default_platform_trash() -> impl PlatformTrash {
    mintdisk_platform_win::WinTrash
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn default_platform_trash() -> impl PlatformTrash {
    struct UnsupportedTrash;
    impl PlatformTrash for UnsupportedTrash {
        fn move_to_trash(&self, _path: &Path) -> Result<(), mintdisk_core::TrashError> {
            Err(mintdisk_core::TrashError::UnsupportedRecycleBin(
                "当前平台尚未实现回收站适配".to_string(),
            ))
        }
    }
    UnsupportedTrash
}
