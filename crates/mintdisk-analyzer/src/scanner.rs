use crate::model::{
    AnalysisReport, AnalyzeError, AnalyzeOptions, DirNode, LargeFileEntry, ScanProgress,
};
use crate::platform::{inspect_metadata, is_permission_denied, should_skip_virtual_mount};
use mintdisk_core::ScanCancelToken;
use std::cmp::Ordering as CmpOrdering;
use std::collections::{BinaryHeap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

const MAX_ACCESS_DENIED_SAMPLES: usize = 20;
const PROGRESS_EMIT_MASK: u64 = 0xFF;

#[derive(Clone, Debug, Eq, PartialEq)]
struct MinLargeFile(LargeFileEntry);

impl Ord for MinLargeFile {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        // 反向比较以构造最小堆，方便在 O(log K) 内淘汰堆顶最小元素
        other
            .0
            .physical_bytes
            .cmp(&self.0.physical_bytes)
            .then_with(|| other.0.logical_bytes.cmp(&self.0.logical_bytes))
            .then_with(|| other.0.path.cmp(&self.0.path))
    }
}

impl PartialOrd for MinLargeFile {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

struct QueueState {
    pending: VecDeque<(usize, PathBuf)>,
    active_workers: usize,
    closed: bool,
}

struct SharedCounters {
    scanned_files: AtomicU64,
    scanned_dirs: AtomicU64,
    total_physical_bytes: AtomicU64,
    total_logical_bytes: AtomicU64,
    hardlink_dedup_count: AtomicU64,
    cloud_placeholder_count: AtomicU64,
    skipped_symlinks: AtomicU64,
    access_denied_count: AtomicU64,
}

impl SharedCounters {
    fn new() -> Self {
        Self {
            scanned_files: AtomicU64::new(0),
            scanned_dirs: AtomicU64::new(0),
            total_physical_bytes: AtomicU64::new(0),
            total_logical_bytes: AtomicU64::new(0),
            hardlink_dedup_count: AtomicU64::new(0),
            cloud_placeholder_count: AtomicU64::new(0),
            skipped_symlinks: AtomicU64::new(0),
            access_denied_count: AtomicU64::new(0),
        }
    }

    fn snapshot(&self) -> ScanProgress {
        ScanProgress {
            scanned_files: self.scanned_files.load(Ordering::Relaxed),
            scanned_dirs: self.scanned_dirs.load(Ordering::Relaxed),
            total_physical_bytes: self.total_physical_bytes.load(Ordering::Relaxed),
            total_logical_bytes: self.total_logical_bytes.load(Ordering::Relaxed),
            cloud_placeholder_count: self.cloud_placeholder_count.load(Ordering::Relaxed),
            access_denied_count: self.access_denied_count.load(Ordering::Relaxed),
        }
    }
}

/// 高速多线程并发磁盘空间分析入口（严格只读，绝不修改任何文件）。
pub fn analyze_directory(
    root: &Path,
    options: &AnalyzeOptions,
    cancel: Option<&ScanCancelToken>,
    on_progress: Option<&(dyn Fn(ScanProgress) + Send + Sync)>,
) -> Result<AnalysisReport, AnalyzeError> {
    let started = Instant::now();
    let root_meta = match fs::symlink_metadata(root) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(AnalyzeError::NotFound(root.to_path_buf()));
        }
        Err(err) => return Err(AnalyzeError::MetadataFailed(err)),
    };

    let root_info = inspect_metadata(root).map_err(AnalyzeError::MetadataFailed)?;
    if root_info.is_symlink_or_reparse {
        return Err(AnalyzeError::RootIsSymlink(root.to_path_buf()));
    }

    let root_name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| root.display().to_string());

    // 若扫描目标本身是单个文件，直接返回单节点报告
    if !root_meta.is_dir() {
        let root_node = DirNode {
            id: 0,
            parent: None,
            name: root_name,
            children: Vec::new(),
            direct_physical_bytes: root_info.physical_bytes,
            direct_logical_bytes: root_info.logical_bytes,
            total_physical_bytes: root_info.physical_bytes,
            total_logical_bytes: root_info.logical_bytes,
            direct_file_count: 1,
            total_file_count: 1,
            total_dir_count: 0,
            cloud_placeholder_count: u64::from(root_info.is_cloud_placeholder),
            access_denied_count: 0,
        };
        let mut top_files = Vec::new();
        if options.top_files_limit > 0 {
            top_files.push(LargeFileEntry {
                path: root.to_path_buf(),
                physical_bytes: root_info.physical_bytes,
                logical_bytes: root_info.logical_bytes,
                is_cloud_placeholder: root_info.is_cloud_placeholder,
            });
        }
        return Ok(AnalysisReport {
            root_path: root.to_path_buf(),
            nodes: vec![root_node],
            top_files,
            total_physical_bytes: root_info.physical_bytes,
            total_logical_bytes: root_info.logical_bytes,
            total_files: 1,
            total_dirs: 0,
            hardlink_dedup_count: 0,
            cloud_placeholder_count: u64::from(root_info.is_cloud_placeholder),
            skipped_symlinks: 0,
            access_denied_count: 0,
            access_denied_samples: Vec::new(),
            cancelled: false,
            duration_ms: started.elapsed().as_millis() as u64,
        });
    }

    let root_device_id = root_info.device_id;
    let worker_count = if options.worker_threads > 0 {
        options.worker_threads
    } else {
        std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 12))
            .unwrap_or(4)
    };

    let initial_root = DirNode {
        id: 0,
        parent: None,
        name: root_name,
        children: Vec::new(),
        direct_physical_bytes: 0,
        direct_logical_bytes: 0,
        total_physical_bytes: 0,
        total_logical_bytes: 0,
        direct_file_count: 0,
        total_file_count: 0,
        total_dir_count: 0,
        cloud_placeholder_count: 0,
        access_denied_count: 0,
    };

    let arena = Mutex::new(vec![initial_root]);
    let seen_hardlinks: Mutex<HashSet<(u64, u64)>> = Mutex::new(HashSet::new());
    let denied_samples: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    let top_heaps: Mutex<Vec<BinaryHeap<MinLargeFile>>> = Mutex::new(Vec::new());
    let counters = SharedCounters::new();

    let mut initial_queue = VecDeque::new();
    initial_queue.push_back((0usize, root.to_path_buf()));
    let queue_pair = (
        Mutex::new(QueueState {
            pending: initial_queue,
            active_workers: 0,
            closed: false,
        }),
        Condvar::new(),
    );

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| {
                let mut local_top: BinaryHeap<MinLargeFile> =
                    BinaryHeap::with_capacity(options.top_files_limit.saturating_add(1));

                loop {
                    if is_cancelled(cancel) {
                        let (lock, cvar) = &queue_pair;
                        let mut state = lock.lock().unwrap();
                        state.closed = true;
                        cvar.notify_all();
                        break;
                    }

                    let task = {
                        let (lock, cvar) = &queue_pair;
                        let mut state = lock.lock().unwrap();
                        loop {
                            if is_cancelled(cancel) {
                                state.closed = true;
                                cvar.notify_all();
                                break None;
                            }
                            if let Some(item) = state.pending.pop_front() {
                                state.active_workers += 1;
                                break Some(item);
                            }
                            if state.active_workers == 0 || state.closed {
                                state.closed = true;
                                cvar.notify_all();
                                break None;
                            }
                            let (next_state, _) = cvar
                                .wait_timeout(state, Duration::from_millis(40))
                                .unwrap();
                            state = next_state;
                        }
                    };

                    let Some((dir_id, dir_path)) = task else {
                        break;
                    };

                    let mut local_phys = 0u64;
                    let mut local_logic = 0u64;
                    let mut local_files = 0u64;
                    let mut local_cloud = 0u64;
                    let mut local_denied = 0u64;
                    let mut sub_dirs: Vec<(String, PathBuf)> = Vec::new();

                    match fs::read_dir(&dir_path) {
                        Ok(entries) => {
                            for (idx, entry_res) in entries.enumerate() {
                                if (idx & 63) == 0 && is_cancelled(cancel) {
                                    break;
                                }
                                let entry = match entry_res {
                                    Ok(e) => e,
                                    Err(err) => {
                                        if is_permission_denied(&err) {
                                            local_denied += 1;
                                            counters
                                                .access_denied_count
                                                .fetch_add(1, Ordering::Relaxed);
                                        }
                                        continue;
                                    }
                                };

                                let entry_path = entry.path();
                                let entry_ft = match entry.file_type() {
                                    Ok(ft) => ft,
                                    Err(err) => {
                                        if is_permission_denied(&err) {
                                            local_denied += 1;
                                            record_denied_sample(&denied_samples, &entry_path);
                                            counters
                                                .access_denied_count
                                                .fetch_add(1, Ordering::Relaxed);
                                        }
                                        continue;
                                    }
                                };

                                if entry_ft.is_symlink() {
                                    counters.skipped_symlinks.fetch_add(1, Ordering::Relaxed);
                                    continue;
                                }

                                let info = match inspect_metadata(&entry_path) {
                                    Ok(i) => i,
                                    Err(err) => {
                                        if is_permission_denied(&err) {
                                            local_denied += 1;
                                            record_denied_sample(&denied_samples, &entry_path);
                                            counters
                                                .access_denied_count
                                                .fetch_add(1, Ordering::Relaxed);
                                        }
                                        continue;
                                    }
                                };

                                // 严禁跟随符号链接、NTFS Junction 或重解析点
                                if info.is_symlink_or_reparse {
                                    counters.skipped_symlinks.fetch_add(1, Ordering::Relaxed);
                                    continue;
                                }

                                if entry_ft.is_dir() {
                                    if should_skip_virtual_mount(root, &entry_path) {
                                        continue;
                                    }
                                    if options.stay_on_same_filesystem
                                        && let (Some(r_dev), Some(c_dev)) =
                                            (root_device_id, info.device_id)
                                        && r_dev != c_dev
                                    {
                                        continue;
                                    }
                                    let name = entry.file_name().to_string_lossy().into_owned();
                                    sub_dirs.push((name, entry_path));
                                } else {
                                    local_files += 1;
                                    if info.is_cloud_placeholder {
                                        local_cloud += 1;
                                        counters
                                            .cloud_placeholder_count
                                            .fetch_add(1, Ordering::Relaxed);
                                        // 云端占位文件不计入本地物理占用，也绝不触发云盘回拉下载
                                        local_logic = local_logic.saturating_add(info.logical_bytes);
                                        continue;
                                    }

                                    // 硬链接去重：仅当 link_count > 1 时加锁查重，保持高并发无锁热路径
                                    let is_duplicate_hardlink = if info.link_count > 1
                                        && let (Some(dev), Some(ino)) =
                                            (info.device_id, info.inode)
                                    {
                                        let mut seen = seen_hardlinks.lock().unwrap();
                                        !seen.insert((dev, ino))
                                    } else {
                                        false
                                    };

                                    if is_duplicate_hardlink {
                                        counters
                                            .hardlink_dedup_count
                                            .fetch_add(1, Ordering::Relaxed);
                                        continue;
                                    }

                                    local_phys = local_phys.saturating_add(info.physical_bytes);
                                    local_logic = local_logic.saturating_add(info.logical_bytes);

                                    push_top_file(
                                        &mut local_top,
                                        options.top_files_limit,
                                        LargeFileEntry {
                                            path: entry_path,
                                            physical_bytes: info.physical_bytes,
                                            logical_bytes: info.logical_bytes,
                                            is_cloud_placeholder: false,
                                        },
                                    );
                                }
                            }
                        }
                        Err(err) => {
                            if is_permission_denied(&err) {
                                local_denied += 1;
                                record_denied_sample(&denied_samples, &dir_path);
                                counters
                                    .access_denied_count
                                    .fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }

                    // 更新全局原子统计并按节流频率回调进度
                    counters
                        .scanned_files
                        .fetch_add(local_files, Ordering::Relaxed);
                    counters
                        .total_physical_bytes
                        .fetch_add(local_phys, Ordering::Relaxed);
                    counters
                        .total_logical_bytes
                        .fetch_add(local_logic, Ordering::Relaxed);
                    let dirs_done = counters.scanned_dirs.fetch_add(1, Ordering::Relaxed) + 1;
                    if let Some(cb) = on_progress
                        && (dirs_done & PROGRESS_EMIT_MASK) == 0
                    {
                        cb(counters.snapshot());
                    }

                    // 单个目录扫描完毕后一次性写入 Arena 并分配子目录节点 ID
                    let new_tasks = {
                        let mut nodes = arena.lock().unwrap();
                        let mut created = Vec::with_capacity(sub_dirs.len());
                        let mut child_ids = Vec::with_capacity(sub_dirs.len());

                        if !is_cancelled(cancel) {
                            for (name, path) in sub_dirs {
                                let child_id = nodes.len();
                                nodes.push(DirNode {
                                    id: child_id,
                                    parent: Some(dir_id),
                                    name,
                                    children: Vec::new(),
                                    direct_physical_bytes: 0,
                                    direct_logical_bytes: 0,
                                    total_physical_bytes: 0,
                                    total_logical_bytes: 0,
                                    direct_file_count: 0,
                                    total_file_count: 0,
                                    total_dir_count: 0,
                                    cloud_placeholder_count: 0,
                                    access_denied_count: 0,
                                });
                                child_ids.push(child_id);
                                created.push((child_id, path));
                            }
                        }

                        let current = &mut nodes[dir_id];
                        current.children = child_ids;
                        current.direct_physical_bytes = local_phys;
                        current.direct_logical_bytes = local_logic;
                        current.direct_file_count = local_files;
                        current.cloud_placeholder_count = local_cloud;
                        current.access_denied_count = local_denied;
                        created
                    };

                    // 交还工作计数并入队子目录
                    {
                        let (lock, cvar) = &queue_pair;
                        let mut state = lock.lock().unwrap();
                        state.active_workers -= 1;
                        if is_cancelled(cancel) {
                            state.closed = true;
                            cvar.notify_all();
                        } else {
                            let added = !new_tasks.is_empty();
                            for item in new_tasks {
                                state.pending.push_back(item);
                            }
                            if state.pending.is_empty() && state.active_workers == 0 {
                                state.closed = true;
                                cvar.notify_all();
                            } else if added {
                                cvar.notify_all();
                            }
                        }
                    }
                }

                top_heaps.lock().unwrap().push(local_top);
            });
        }
    });

    if let Some(cb) = on_progress {
        cb(counters.snapshot());
    }

    let mut nodes = arena.into_inner().unwrap();
    rollup_and_sort_arena(&mut nodes);

    // 合并各线程本地 Top 大文件堆
    let mut merged: BinaryHeap<MinLargeFile> =
        BinaryHeap::with_capacity(options.top_files_limit.saturating_add(1));
    for heap in top_heaps.into_inner().unwrap() {
        for entry in heap {
            push_top_file(&mut merged, options.top_files_limit, entry.0);
        }
    }
    let mut top_files: Vec<LargeFileEntry> = merged.into_iter().map(|w| w.0).collect();
    top_files.sort_by(|a, b| {
        b.physical_bytes
            .cmp(&a.physical_bytes)
            .then_with(|| b.logical_bytes.cmp(&a.logical_bytes))
            .then_with(|| a.path.cmp(&b.path))
    });

    let root_summary = &nodes[0];
    let total_physical_bytes = root_summary.total_physical_bytes;
    let total_logical_bytes = root_summary.total_logical_bytes;
    let total_files = root_summary.total_file_count;
    let total_dirs = root_summary.total_dir_count;
    let cloud_placeholder_count = root_summary.cloud_placeholder_count;
    let access_denied_count = counters.access_denied_count.load(Ordering::Relaxed);
    let access_denied_samples = denied_samples.into_inner().unwrap();

    Ok(AnalysisReport {
        root_path: root.to_path_buf(),
        nodes,
        top_files,
        total_physical_bytes,
        total_logical_bytes,
        total_files,
        total_dirs,
        hardlink_dedup_count: counters.hardlink_dedup_count.load(Ordering::Relaxed),
        cloud_placeholder_count,
        skipped_symlinks: counters.skipped_symlinks.load(Ordering::Relaxed),
        access_denied_count,
        access_denied_samples,
        cancelled: is_cancelled(cancel),
        duration_ms: started.elapsed().as_millis() as u64,
    })
}

/// 自底向上单趟 O(N) 归约整棵目录树，并把每个目录的子节点按物理体积降序排列。
/// 由于父节点总是早于子节点分配，保证 `parent_id < child_id` 恒成立，无需递归。
fn rollup_and_sort_arena(nodes: &mut [DirNode]) {
    for node in nodes.iter_mut() {
        node.total_physical_bytes = node.direct_physical_bytes;
        node.total_logical_bytes = node.direct_logical_bytes;
        node.total_file_count = node.direct_file_count;
        node.total_dir_count = 0;
    }

    for id in (1..nodes.len()).rev() {
        let phys = nodes[id].total_physical_bytes;
        let logic = nodes[id].total_logical_bytes;
        let files = nodes[id].total_file_count;
        let sub_dirs = nodes[id].total_dir_count + 1;
        let cloud = nodes[id].cloud_placeholder_count;
        let denied = nodes[id].access_denied_count;
        if let Some(parent_id) = nodes[id].parent {
            let parent = &mut nodes[parent_id];
            parent.total_physical_bytes = parent.total_physical_bytes.saturating_add(phys);
            parent.total_logical_bytes = parent.total_logical_bytes.saturating_add(logic);
            parent.total_file_count = parent.total_file_count.saturating_add(files);
            parent.total_dir_count = parent.total_dir_count.saturating_add(sub_dirs);
            parent.cloud_placeholder_count = parent.cloud_placeholder_count.saturating_add(cloud);
            parent.access_denied_count = parent.access_denied_count.saturating_add(denied);
        }
    }

    let sizes: Vec<(u64, u64)> = nodes
        .iter()
        .map(|n| (n.total_physical_bytes, n.total_logical_bytes))
        .collect();
    for node in nodes.iter_mut() {
        node.children.sort_by(|&a, &b| {
            sizes[b]
                .0
                .cmp(&sizes[a].0)
                .then_with(|| sizes[b].1.cmp(&sizes[a].1))
        });
    }
}

fn push_top_file(heap: &mut BinaryHeap<MinLargeFile>, limit: usize, entry: LargeFileEntry) {
    if limit == 0 {
        return;
    }
    let wrapped = MinLargeFile(entry);
    if heap.len() < limit {
        heap.push(wrapped);
    } else if let Some(smallest) = heap.peek()
        && wrapped < *smallest
    {
        heap.pop();
        heap.push(wrapped);
    }
}

fn record_denied_sample(samples: &Mutex<Vec<PathBuf>>, path: &Path) {
    let mut guard = samples.lock().unwrap();
    if guard.len() < MAX_ACCESS_DENIED_SAMPLES {
        guard.push(path.to_path_buf());
    }
}

fn is_cancelled(cancel: Option<&ScanCancelToken>) -> bool {
    cancel.is_some_and(ScanCancelToken::is_cancelled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn analyzes_nested_tree_sorts_children_and_extracts_top_files() {
        let dir = tempdir().expect("tempdir");
        let small_dir = dir.path().join("small");
        let big_dir = dir.path().join("big").join("nested");
        fs::create_dir_all(&small_dir).expect("create small");
        fs::create_dir_all(&big_dir).expect("create big");

        fs::write(small_dir.join("a.bin"), vec![1u8; 4096]).expect("write a");
        fs::write(big_dir.join("b.bin"), vec![2u8; 32768]).expect("write b");
        fs::write(big_dir.join("c.bin"), vec![3u8; 16384]).expect("write c");

        let opts = AnalyzeOptions {
            top_files_limit: 2,
            ..AnalyzeOptions::default()
        };
        let report = analyze_directory(dir.path(), &opts, None, None).expect("analyze");

        assert!(!report.cancelled);
        assert_eq!(report.total_files, 3);
        assert_eq!(report.total_dirs, 3); // small, big, big/nested
        assert_eq!(report.total_logical_bytes, 4096 + 32768 + 16384);
        assert!(report.total_physical_bytes > 0);

        let root_children = report.children_of(0);
        assert_eq!(root_children.len(), 2);
        assert_eq!(root_children[0].name, "big");
        assert_eq!(root_children[1].name, "small");
        assert_eq!(report.node_path(root_children[0].id), dir.path().join("big"));

        assert_eq!(report.top_files.len(), 2);
        assert_eq!(report.top_files[0].logical_bytes, 32768);
        assert_eq!(report.top_files[1].logical_bytes, 16384);
    }

    #[cfg(unix)]
    #[test]
    fn deduplicates_hardlinks_and_skips_symlink_loops() {
        use std::os::unix::fs::symlink;

        let dir = tempdir().expect("tempdir");
        let sub = dir.path().join("sub");
        fs::create_dir_all(&sub).expect("create sub");

        let original = dir.path().join("orig.bin");
        let hard = sub.join("hard.bin");
        fs::write(&original, vec![7u8; 16384]).expect("write orig");
        fs::hard_link(&original, &hard).expect("create hardlink");

        // 构造指向根目录的循环符号链接，扫描器必须安全跳过而非陷入死循环
        symlink(dir.path(), sub.join("loop_to_root")).expect("create loop symlink");

        let report =
            analyze_directory(dir.path(), &AnalyzeOptions::default(), None, None).expect("analyze");
        assert_eq!(report.hardlink_dedup_count, 1);
        assert_eq!(report.skipped_symlinks, 1);
        assert_eq!(report.total_logical_bytes, 16384);
    }

    #[test]
    fn honors_cancel_token_immediately() {
        let dir = tempdir().expect("tempdir");
        fs::write(dir.path().join("file.bin"), vec![1u8; 4096]).expect("write");

        let cancel = ScanCancelToken::new();
        cancel.cancel();

        let report =
            analyze_directory(dir.path(), &AnalyzeOptions::default(), Some(&cancel), None)
                .expect("analyze");
        assert!(report.cancelled);
        assert_eq!(report.total_files, 0);
    }
}
