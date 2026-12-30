use mintdisk_core::{DiskVolumeInfo, SystemHardwareInfo};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// 单个活跃进程的资源快照条目。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProcessUsageItem {
    pub pid: u32,
    pub name: String,
    pub memory_bytes: u64,
    pub cpu_percent: f64,
    /// 关联的本地应用包或可执行文件路径（供桌面端按需提取原生图标）。
    #[serde(default)]
    pub executable_path: Option<PathBuf>,
    /// 桌面端安全图标地址（如 `./app-icon/ic_...`）。
    #[serde(default)]
    pub icon_url: Option<String>,
}

/// 推给前端状态看板与 CLI 的一次实时系统健康快照（按需采样，关窗即停）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SystemStatusSnapshot {
    pub hardware: SystemHardwareInfo,
    pub health_score: u8,
    pub health_label: String,
    pub health_note: String,
    pub cpu_percent: f64,
    pub cpu_user_percent: f64,
    pub cpu_sys_percent: f64,
    pub load_avg_1m: Option<f64>,
    pub cpu_history: Vec<f64>,
    pub memory_used_bytes: u64,
    pub memory_total_bytes: u64,
    pub memory_percent: f64,
    pub swap_used_bytes: u64,
    pub volumes: Vec<DiskVolumeInfo>,
    pub net_rx_bytes_per_sec: u64,
    pub net_tx_bytes_per_sec: u64,
    pub net_interface: String,
    pub net_history_kib: Vec<f64>,
    pub process_count: usize,
    pub top_processes: Vec<ProcessUsageItem>,
    pub sample_duration_ms: u64,
}
