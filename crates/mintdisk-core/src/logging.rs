use crate::config::{AppConfig, AppPaths};
use crate::model::{CleanModule, DeleteMode};
use crate::redact::{redact_path, redact_text};
use chrono::Local;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// 单个日志文件上限：1 MiB，轮转保留 2 份（当前文件 + `.1` 备份）。
pub const MAX_LOG_FILE_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

impl LogLevel {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OperationStatus {
    Ok,
    Blocked,
    Failed,
}

impl OperationStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Blocked => "blocked",
            Self::Failed => "failed",
        }
    }
}

/// 单条操作审计记录（写入 `logs/operations.log`）。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OperationAuditEntry {
    pub mode: DeleteMode,
    pub module: CleanModule,
    pub status: OperationStatus,
    pub bytes: u64,
    pub path: PathBuf,
    pub reason: Option<String>,
}

/// 线程安全的双份滚动日志写入器（单文件 1 MiB × 2 份）。
#[derive(Clone, Debug)]
struct RollingLogWriter {
    path: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl RollingLogWriter {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            lock: Arc::new(Mutex::new(())),
        }
    }

    fn backup_path(&self) -> PathBuf {
        let mut os = self.path.as_os_str().to_os_string();
        os.push(".1");
        PathBuf::from(os)
    }

    fn append_line(&self, raw_line: &str) -> io::Result<()> {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }

        let sanitized = redact_text(raw_line).replace(['\r', '\n'], " ");
        let incoming_len = sanitized.len() as u64 + 1;

        let current_size = fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        if current_size > 0 && current_size.saturating_add(incoming_len) > MAX_LOG_FILE_BYTES {
            let backup = self.backup_path();
            if backup.exists() {
                let _ = fs::remove_file(&backup);
            }
            fs::rename(&self.path, &backup)?;
        }

        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        writeln!(file, "{sanitized}")?;
        file.flush()?;
        Ok(())
    }

    fn read_recent_lines(&self, limit: usize) -> io::Result<Vec<String>> {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        if limit == 0 {
            return Ok(Vec::new());
        }

        let mut lines = Vec::new();
        let backup = self.backup_path();
        if backup.exists()
            && let Ok(content) = fs::read_to_string(&backup)
        {
            lines.extend(content.lines().map(ToOwned::to_owned));
        }
        if self.path.exists() {
            let content = fs::read_to_string(&self.path)?;
            lines.extend(content.lines().map(ToOwned::to_owned));
        }

        if lines.len() > limit {
            lines.drain(..lines.len() - limit);
        }
        Ok(lines)
    }
}

/// 运行与崩溃日志器（`logs/mintdisk.log`）。
#[derive(Clone, Debug)]
pub struct AppLogger {
    writer: RollingLogWriter,
}

impl AppLogger {
    pub fn new(log_file: PathBuf) -> Self {
        Self {
            writer: RollingLogWriter::new(log_file),
        }
    }

    pub fn from_paths(paths: &AppPaths) -> Self {
        Self::new(paths.app_log_file.clone())
    }

    pub fn log(&self, level: LogLevel, module: &str, message: &str) {
        let ts = Local::now().format("%Y-%m-%d %H:%M:%S");
        let line = format!("[{ts}] [{}] [{module}] {message}", level.as_str());
        let _ = self.writer.append_line(&line);
    }

    pub fn info(&self, module: &str, message: &str) {
        self.log(LogLevel::Info, module, message);
    }

    pub fn warn(&self, module: &str, message: &str) {
        self.log(LogLevel::Warn, module, message);
    }

    pub fn error(&self, module: &str, message: &str) {
        self.log(LogLevel::Error, module, message);
    }

    pub fn read_recent(&self, limit: usize) -> io::Result<Vec<String>> {
        self.writer.read_recent_lines(limit)
    }

    pub fn path(&self) -> &Path {
        &self.writer.path
    }

    /// 注册全局 Panic 崩溃钩子，将脱敏后的崩溃位置与消息写入 `logs/mintdisk.log`。
    pub fn install_panic_hook(&self) {
        let logger = self.clone();
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let location = info
                .location()
                .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()))
                .unwrap_or_else(|| "unknown".to_string());
            let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = info.payload().downcast_ref::<String>() {
                s.clone()
            } else {
                "non-string panic payload".to_string()
            };
            logger.error("panic", &format!("location={location} payload={payload}"));
            previous(info);
        }));
    }
}

/// 持久化操作审计日志器（`logs/operations.log`）。
#[derive(Clone, Debug)]
pub struct OperationAuditLog {
    writer: RollingLogWriter,
}

impl OperationAuditLog {
    pub fn new(log_file: PathBuf) -> Self {
        Self {
            writer: RollingLogWriter::new(log_file),
        }
    }

    pub fn from_paths(paths: &AppPaths) -> Self {
        Self::new(paths.operations_log_file.clone())
    }

    pub fn record(&self, entry: &OperationAuditEntry) -> io::Result<()> {
        let ts = Local::now().format("%Y-%m-%d %H:%M:%S");
        let redacted_path = escape_quoted(&redact_path(&entry.path));
        let line = match &entry.reason {
            Some(reason) if !reason.trim().is_empty() => {
                let escaped_reason = escape_quoted(&redact_text(reason));
                format!(
                    "[{ts}] [OP] mode={} module={} status={} bytes={} reason=\"{escaped_reason}\" path=\"{redacted_path}\"",
                    entry.mode.as_str(),
                    entry.module.as_str(),
                    entry.status.as_str(),
                    entry.bytes,
                )
            }
            _ => {
                format!(
                    "[{ts}] [OP] mode={} module={} status={} bytes={} path=\"{redacted_path}\"",
                    entry.mode.as_str(),
                    entry.module.as_str(),
                    entry.status.as_str(),
                    entry.bytes,
                )
            }
        };
        self.writer.append_line(&line)
    }

    pub fn read_recent(&self, limit: usize) -> io::Result<Vec<String>> {
        self.writer.read_recent_lines(limit)
    }

    pub fn path(&self) -> &Path {
        &self.writer.path
    }
}

/// 生成面向用户复制或导出的脱敏诊断排障报告。
pub fn build_diagnostic_report(
    paths: &AppPaths,
    config: &AppConfig,
    app_version: &str,
    max_lines_per_log: usize,
) -> String {
    let app_logger = AppLogger::from_paths(paths);
    let op_logger = OperationAuditLog::from_paths(paths);

    let app_lines = app_logger.read_recent(max_lines_per_log).unwrap_or_default();
    let op_lines = op_logger.read_recent(max_lines_per_log).unwrap_or_default();

    let mut report = String::new();
    report.push_str("=== MintDisk 脱敏诊断报告 ===\n");
    report.push_str(&format!(
        "生成时间: {}\n",
        Local::now().format("%Y-%m-%d %H:%M:%S")
    ));
    report.push_str(&format!("应用版本: {app_version}\n"));
    report.push_str(&format!(
        "系统平台: {} / {}\n",
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    report.push_str(&format!("数据目录: {}\n", redact_path(&paths.data_dir)));
    report.push_str(&format!(
        "白名单数量: {} 项 | 活跃项目保护: {} 天 | 旧安装包阈值: {} 天\n",
        config.whitelist.entries.len(),
        config.active_project_days,
        config.old_installer_days
    ));

    report.push_str("\n--- 最近操作审计日志 (operations.log) ---\n");
    if op_lines.is_empty() {
        report.push_str("(暂无记录)\n");
    } else {
        for line in op_lines {
            report.push_str(&line);
            report.push('\n');
        }
    }

    report.push_str("\n--- 最近运行与诊断日志 (mintdisk.log) ---\n");
    if app_lines.is_empty() {
        report.push_str("(暂无记录)\n");
    } else {
        for line in app_lines {
            report.push_str(&line);
            report.push('\n');
        }
    }

    report
}

fn escape_quoted(input: &str) -> String {
    input
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace(['\r', '\n'], " ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn operation_audit_log_formats_and_reads_recent_entries() {
        let dir = tempdir().expect("tempdir");
        let paths = AppPaths::from_root(dir.path().join("MintDisk"));
        let audit = OperationAuditLog::from_paths(&paths);

        audit
            .record(&OperationAuditEntry {
                mode: DeleteMode::Trash,
                module: CleanModule::Purge,
                status: OperationStatus::Ok,
                bytes: 2048,
                path: PathBuf::from("/tmp/project-a/target"),
                reason: None,
            })
            .expect("record ok");

        audit
            .record(&OperationAuditEntry {
                mode: DeleteMode::Trash,
                module: CleanModule::Cache,
                status: OperationStatus::Blocked,
                bytes: 0,
                path: PathBuf::from("/tmp/keep-me"),
                reason: Some("命中用户白名单".to_string()),
            })
            .expect("record blocked");

        let lines = audit.read_recent(10).expect("read recent");
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("[OP] mode=trash module=purge status=ok bytes=2048"));
        assert!(lines[1].contains("status=blocked bytes=0 reason=\"命中用户白名单\""));
    }

    #[test]
    fn rolling_log_rotates_at_one_mib_and_redacts_secrets() {
        let dir = tempdir().expect("tempdir");
        let paths = AppPaths::from_root(dir.path().join("MintDisk"));
        let logger = AppLogger::from_paths(&paths);

        let chunk = "x".repeat(1024);
        for idx in 0..1060 {
            logger.info("test", &format!("seq={idx} token=supersecret123 {chunk}"));
        }

        let backup = paths.app_log_file.with_extension("log.1");
        assert!(backup.exists(), "expected rotated .1 backup file");
        assert!(paths.app_log_file.exists(), "expected active log file");
        assert!(fs::metadata(&paths.app_log_file).unwrap().len() <= MAX_LOG_FILE_BYTES);

        let recent = logger.read_recent(5).expect("read recent");
        assert_eq!(recent.len(), 5);
        assert!(recent.iter().all(|line| !line.contains("supersecret123")));
        assert!(recent.iter().all(|line| line.contains("token=[REDACTED]")));
    }

    #[test]
    fn diagnostic_report_includes_metadata_and_logs() {
        let dir = tempdir().expect("tempdir");
        let paths = AppPaths::from_root(dir.path().join("MintDisk"));
        let logger = AppLogger::from_paths(&paths);
        logger.info("startup", "boot ok");

        let report = build_diagnostic_report(&paths, &AppConfig::default(), "0.1.0", 20);
        assert!(report.contains("MintDisk 脱敏诊断报告"));
        assert!(report.contains("0.1.0"));
        assert!(report.contains("boot ok"));
    }
}
