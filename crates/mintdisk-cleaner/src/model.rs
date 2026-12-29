use mintdisk_core::CleanCandidate;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Instant;

/// 扫描阶段因安全规则、白名单或权限被跳过的路径记录。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SkippedEntry {
    pub path: PathBuf,
    pub reason: String,
}

/// 清理扫描器只读预览输出（绝不执行删除动作）。
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CleanScanReport {
    pub candidates: Vec<CleanCandidate>,
    pub protected_skipped: Vec<SkippedEntry>,
    pub total_reclaimable_bytes: u64,
    pub default_selected_bytes: u64,
    pub access_denied_count: u64,
    pub cancelled: bool,
    pub duration_ms: u64,
}

impl CleanScanReport {
    /// 按可释放体积降序排列并汇总统计字段。
    pub fn finalize(&mut self, started: Instant) {
        self.candidates.sort_by(|a, b| {
            b.size_bytes
                .cmp(&a.size_bytes)
                .then_with(|| a.path.cmp(&b.path))
        });
        self.total_reclaimable_bytes = self
            .candidates
            .iter()
            .fold(0u64, |acc, c| acc.saturating_add(c.size_bytes));
        self.default_selected_bytes = self
            .candidates
            .iter()
            .filter(|c| c.default_selected)
            .fold(0u64, |acc, c| acc.saturating_add(c.size_bytes));
        self.duration_ms = started.elapsed().as_millis() as u64;
    }

    /// 合并另一份扫描报告（例如把旧安装包与安全缓存汇总到统一预览清单）。
    pub fn merge(&mut self, other: Self) {
        self.candidates.extend(other.candidates);
        self.protected_skipped.extend(other.protected_skipped);
        self.access_denied_count = self
            .access_denied_count
            .saturating_add(other.access_denied_count);
        self.cancelled |= other.cancelled;
    }
}
