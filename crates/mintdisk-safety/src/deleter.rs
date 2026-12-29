use crate::guard::{PathGuard, is_symlink_or_reparse};
use mintdisk_core::{
    AppLogger, CleanModule, DeleteMode, OperationAuditEntry, OperationAuditLog, OperationStatus,
    PlatformTrash, ScanCancelToken,
};
use std::fs;
use std::path::{Path, PathBuf};

/// 单条待删除请求。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeleteRequest {
    pub path: PathBuf,
    pub module: CleanModule,
    pub mode: DeleteMode,
    pub expected_bytes: u64,
    /// 若提供扫描根目录，则执行前强制校验同卷边界，防止跨挂载点误删。
    pub scan_root: Option<PathBuf>,
}

/// 单条删除结果状态。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeleteStatus {
    Deleted,
    Blocked,
    Failed,
}

/// 单条删除结果明细。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeleteItemOutcome {
    pub path: PathBuf,
    pub mode: DeleteMode,
    pub status: DeleteStatus,
    pub reclaimed_bytes: u64,
    pub reason: Option<String>,
}

/// 批量清理汇总报告。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DeleteBatchReport {
    pub outcomes: Vec<DeleteItemOutcome>,
    pub succeeded: usize,
    pub blocked: usize,
    pub failed: usize,
    pub reclaimed_bytes: u64,
    pub cancelled: bool,
}

/// 全仓库唯一允许执行文件删除 / 移入回收站的安全执行器。
/// 强制串行经过 PathGuard 校验，单条失败严格隔离，所有结果原子写入 `operations.log`。
pub struct SafeDeleter<T: PlatformTrash> {
    guard: PathGuard,
    trash: T,
    audit_log: OperationAuditLog,
    app_logger: AppLogger,
}

impl<T: PlatformTrash> SafeDeleter<T> {
    pub fn new(
        guard: PathGuard,
        trash: T,
        audit_log: OperationAuditLog,
        app_logger: AppLogger,
    ) -> Self {
        Self {
            guard,
            trash,
            audit_log,
            app_logger,
        }
    }

    pub fn guard(&self) -> &PathGuard {
        &self.guard
    }

    /// 安全执行单条删除动作，并持久化写入审计日志。
    pub fn delete_one(&self, req: &DeleteRequest) -> DeleteItemOutcome {
        // 第 1–3 层：强制通过 PathGuard 校验
        if let Err(violation) = self.guard.validate_path_rules(&req.path) {
            let reason = violation.to_string();
            return self.record_outcome(
                req,
                DeleteStatus::Blocked,
                OperationStatus::Blocked,
                0,
                Some(reason),
            );
        }

        // 校验目标自身存在且不是符号链接/重解析点
        let meta = match fs::symlink_metadata(&req.path) {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return self.record_outcome(
                    req,
                    DeleteStatus::Failed,
                    OperationStatus::Failed,
                    0,
                    Some("目标路径不存在".to_string()),
                );
            }
            Err(err) => {
                return self.record_outcome(
                    req,
                    DeleteStatus::Failed,
                    OperationStatus::Failed,
                    0,
                    Some(format!("读取目标元数据失败: {err}")),
                );
            }
        };

        if is_symlink_or_reparse(&meta) {
            return self.record_outcome(
                req,
                DeleteStatus::Blocked,
                OperationStatus::Blocked,
                0,
                Some("目标为符号链接或重解析点，禁止穿越删除".to_string()),
            );
        }

        if let Some(root) = &req.scan_root
            && let Err(violation) = self.guard.check_same_volume(root, &req.path)
        {
            return self.record_outcome(
                req,
                DeleteStatus::Blocked,
                OperationStatus::Blocked,
                0,
                Some(violation.to_string()),
            );
        }

        let estimated_bytes = if req.expected_bytes > 0 {
            req.expected_bytes
        } else {
            measure_bytes_no_follow(&req.path)
        };

        // 第 5 层：默认移入系统回收站/废纸篓；回收站失败时严禁降级为永久删除
        let exec_result = match req.mode {
            DeleteMode::Trash => self
                .trash
                .move_to_trash(&req.path)
                .map_err(|e| e.to_string()),
            DeleteMode::Permanent => remove_permanently_safe(&req.path, &meta),
        };

        match exec_result {
            Ok(()) => self.record_outcome(
                req,
                DeleteStatus::Deleted,
                OperationStatus::Ok,
                estimated_bytes,
                None,
            ),
            Err(err_msg) => self.record_outcome(
                req,
                DeleteStatus::Failed,
                OperationStatus::Failed,
                0,
                Some(err_msg),
            ),
        }
    }

    /// 批量执行删除，单条失败严格隔离，支持随时取消。
    pub fn delete_batch(
        &self,
        requests: &[DeleteRequest],
        cancel: Option<&ScanCancelToken>,
    ) -> DeleteBatchReport {
        let mut report = DeleteBatchReport::default();

        for req in requests {
            if let Some(token) = cancel
                && token.is_cancelled()
            {
                report.cancelled = true;
                self.app_logger.info("safety", "批量删除已响应取消令牌中止");
                break;
            }

            let outcome = self.delete_one(req);
            match outcome.status {
                DeleteStatus::Deleted => {
                    report.succeeded += 1;
                    report.reclaimed_bytes = report
                        .reclaimed_bytes
                        .saturating_add(outcome.reclaimed_bytes);
                }
                DeleteStatus::Blocked => report.blocked += 1,
                DeleteStatus::Failed => report.failed += 1,
            }
            report.outcomes.push(outcome);
        }

        report
    }

    fn record_outcome(
        &self,
        req: &DeleteRequest,
        status: DeleteStatus,
        op_status: OperationStatus,
        reclaimed_bytes: u64,
        reason: Option<String>,
    ) -> DeleteItemOutcome {
        let entry = OperationAuditEntry {
            mode: req.mode,
            module: req.module,
            status: op_status,
            bytes: reclaimed_bytes,
            path: req.path.clone(),
            reason: reason.clone(),
        };

        if let Err(err) = self.audit_log.record(&entry) {
            self.app_logger
                .error("audit", &format!("写入操作审计日志失败: {err}"));
        }

        if let Some(msg) = &reason {
            match status {
                DeleteStatus::Blocked => {
                    self.app_logger
                        .warn("safety", &format!("已拦截删除请求: {msg}"));
                }
                DeleteStatus::Failed => {
                    self.app_logger
                        .error("safety", &format!("删除条目失败: {msg}"));
                }
                DeleteStatus::Deleted => {}
            }
        }

        DeleteItemOutcome {
            path: req.path.clone(),
            mode: req.mode,
            status,
            reclaimed_bytes,
            reason,
        }
    }
}

/// 永久删除（仅在用户显式二次确认 `DeleteMode::Permanent` 且通过 `PathGuard` 后调用）。
/// 落刀前再次核验非符号链接/重解析点，目录删除采用不跟随符号链接的逐层删除。
fn remove_permanently_safe(path: &Path, meta: &fs::Metadata) -> Result<(), String> {
    if is_symlink_or_reparse(meta) {
        return Err("拒绝永久删除符号链接或重解析点".to_string());
    }
    if meta.is_dir() {
        remove_dir_no_follow(path).map_err(|e| format!("永久删除目录失败: {e}"))
    } else {
        fs::remove_file(path).map_err(|e| format!("永久删除文件失败: {e}"))
    }
}

/// 显式不跟随符号链接/重解析点的安全目录递归删除：
/// 若目录内部嵌有指向外部重要目录的符号链接或 Junction，仅解除链接本身，绝不进入目标目录。
fn remove_dir_no_follow(dir: &Path) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let child_path = entry.path();
        let child_meta = fs::symlink_metadata(&child_path)?;
        if is_symlink_or_reparse(&child_meta) {
            // 仅移除链接本身；Windows 上目录型符号链接/Junction 需用 remove_dir 解除联接，绝不递归其内容
            #[cfg(windows)]
            {
                if child_meta.is_dir() {
                    fs::remove_dir(&child_path)?;
                } else {
                    fs::remove_file(&child_path)?;
                }
            }
            #[cfg(not(windows))]
            {
                fs::remove_file(&child_path)?;
            }
        } else if child_meta.is_dir() {
            remove_dir_no_follow(&child_path)?;
        } else {
            fs::remove_file(&child_path)?;
        }
    }
    fs::remove_dir(dir)
}

/// 统计目标大小用于审计日志；严格使用 `symlink_metadata`，绝不跟随符号链接或重解析点。
fn measure_bytes_no_follow(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if is_symlink_or_reparse(&meta) {
        return 0;
    }
    if !meta.is_dir() {
        return meta.len();
    }

    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let child = entry.path();
            let Ok(child_meta) = fs::symlink_metadata(&child) else {
                continue;
            };
            if is_symlink_or_reparse(&child_meta) {
                continue;
            }
            if child_meta.is_dir() {
                stack.push(child);
            } else {
                total = total.saturating_add(child_meta.len());
            }
        }
    }
    total
}
