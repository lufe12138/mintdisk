use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use thiserror::Error;

/// 磁盘分析配置项。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AnalyzeOptions {
    /// 保留体积最大的前 N 个文件（默认 100）。
    pub top_files_limit: usize,
    /// 是否限制在同一文件系统卷内扫描，跳过外接盘与网络挂载点（默认开启）。
    pub stay_on_same_filesystem: bool,
    /// 并发工作线程数；0 表示按本机核心数自动选择（2..=12）。
    pub worker_threads: usize,
}

impl Default for AnalyzeOptions {
    fn default() -> Self {
        Self {
            top_files_limit: 100,
            stay_on_same_filesystem: true,
            worker_threads: 0,
        }
    }
}

/// 扫描实时进度快照（用于界面或命令行增量展示）。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ScanProgress {
    pub scanned_files: u64,
    pub scanned_dirs: u64,
    pub total_physical_bytes: u64,
    pub total_logical_bytes: u64,
    pub cloud_placeholder_count: u64,
    pub access_denied_count: u64,
}

/// 紧凑型目录树节点（Arena 索引存储，避免每个节点重复保存完整路径字符串）。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DirNode {
    pub id: usize,
    pub parent: Option<usize>,
    pub name: String,
    pub children: Vec<usize>,
    pub direct_physical_bytes: u64,
    pub direct_logical_bytes: u64,
    pub total_physical_bytes: u64,
    pub total_logical_bytes: u64,
    pub direct_file_count: u64,
    pub total_file_count: u64,
    pub total_dir_count: u64,
    pub cloud_placeholder_count: u64,
    pub access_denied_count: u64,
}

/// Top 大文件条目。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LargeFileEntry {
    pub path: PathBuf,
    pub physical_bytes: u64,
    pub logical_bytes: u64,
    pub is_cloud_placeholder: bool,
}

/// 磁盘分析完整结果。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AnalysisReport {
    pub root_path: PathBuf,
    pub nodes: Vec<DirNode>,
    pub top_files: Vec<LargeFileEntry>,
    pub total_physical_bytes: u64,
    pub total_logical_bytes: u64,
    pub total_files: u64,
    pub total_dirs: u64,
    pub hardlink_dedup_count: u64,
    pub cloud_placeholder_count: u64,
    pub skipped_symlinks: u64,
    pub access_denied_count: u64,
    pub access_denied_samples: Vec<PathBuf>,
    pub cancelled: bool,
    pub duration_ms: u64,
}

impl AnalysisReport {
    pub fn root(&self) -> &DirNode {
        &self.nodes[0]
    }

    /// 按需沿父节点索引反推出任意目录节点的完整路径。
    pub fn node_path(&self, node_id: usize) -> PathBuf {
        if node_id == 0 || node_id >= self.nodes.len() {
            return self.root_path.clone();
        }
        let mut segments = Vec::new();
        let mut cursor = Some(node_id);
        while let Some(id) = cursor {
            if id == 0 {
                break;
            }
            let node = &self.nodes[id];
            segments.push(node.name.as_str());
            cursor = node.parent;
        }
        let mut path = self.root_path.clone();
        for seg in segments.into_iter().rev() {
            path.push(seg);
        }
        path
    }

    /// 返回指定节点的直接子目录（已按物理占用降序排列）。
    pub fn children_of(&self, node_id: usize) -> Vec<&DirNode> {
        let Some(node) = self.nodes.get(node_id) else {
            return Vec::new();
        };
        node.children
            .iter()
            .filter_map(|&cid| self.nodes.get(cid))
            .collect()
    }
}

#[derive(Debug, Error)]
pub enum AnalyzeError {
    #[error("扫描目标路径不存在: {0}")]
    NotFound(PathBuf),
    #[error("无法读取扫描根路径元数据: {0}")]
    MetadataFailed(#[source] std::io::Error),
    #[error("扫描根路径本身是符号链接或重解析点，请指定真实目标目录: {0}")]
    RootIsSymlink(PathBuf),
}
