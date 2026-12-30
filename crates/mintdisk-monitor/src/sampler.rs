use crate::model::{ProcessUsageItem, SystemStatusSnapshot};
use mintdisk_core::{DiskVolumeInfo, RawCpuTicks, RawNetSample, RawSystemSample};
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

const HISTORY_LEN: usize = 20;
const TOP_PROCESS_LIMIT: usize = 16;

/// 按需增量系统监控采样器：仅在打开「系统状态」页时创建并按 1.5s 增量采样，切页或关窗立即释放。
#[derive(Debug)]
pub struct MonitorSampler {
    prev_instant: Option<Instant>,
    prev_cpu: Option<RawCpuTicks>,
    prev_net: Option<RawNetSample>,
    prev_proc_cpu_ns: HashMap<u32, u64>,
    cpu_history: VecDeque<f64>,
    net_history_kib: VecDeque<f64>,
}

impl Default for MonitorSampler {
    fn default() -> Self {
        Self::new()
    }
}

impl MonitorSampler {
    pub fn new() -> Self {
        Self {
            prev_instant: None,
            prev_cpu: None,
            prev_net: None,
            prev_proc_cpu_ns: HashMap::new(),
            cpu_history: VecDeque::with_capacity(HISTORY_LEN),
            net_history_kib: VecDeque::with_capacity(HISTORY_LEN),
        }
    }

    /// 采集一次真实系统状态并与上一次快照做增量差值。
    pub fn sample(&mut self) -> SystemStatusSnapshot {
        let started = Instant::now();
        let raw = sample_platform_raw();
        let now = Instant::now();
        let elapsed_secs = self
            .prev_instant
            .map(|prev| now.saturating_duration_since(prev).as_secs_f64())
            .filter(|&s| s >= 0.05);

        let snapshot = self.process_raw(raw, elapsed_secs, started.elapsed().as_millis() as u64);
        self.prev_instant = Some(now);
        snapshot
    }

    /// 纯计算逻辑：将原始平台采样转化为结构化看板快照（便于跨平台精确单测）。
    pub fn process_raw(
        &mut self,
        raw: RawSystemSample,
        elapsed_secs: Option<f64>,
        sample_duration_ms: u64,
    ) -> SystemStatusSnapshot {
        let (cpu_percent, cpu_user_percent, cpu_sys_percent) = match self.prev_cpu {
            Some(prev) => compute_cpu_delta(prev, raw.cpu_ticks),
            None => (0.0, 0.0, 0.0),
        };
        self.prev_cpu = Some(raw.cpu_ticks);

        push_ring(&mut self.cpu_history, cpu_percent);

        let (net_rx_bytes_per_sec, net_tx_bytes_per_sec) = match (&self.prev_net, elapsed_secs) {
            (Some(prev), Some(dt)) => (
                (raw.network.rx_bytes.saturating_sub(prev.rx_bytes) as f64 / dt).round() as u64,
                (raw.network.tx_bytes.saturating_sub(prev.tx_bytes) as f64 / dt).round() as u64,
            ),
            _ => (0, 0),
        };
        self.prev_net = Some(raw.network.clone());

        let total_kib = (net_rx_bytes_per_sec.saturating_add(net_tx_bytes_per_sec)) as f64 / 1024.0;
        push_ring(&mut self.net_history_kib, total_kib);

        let memory_percent = if raw.memory.total_bytes > 0 {
            ((raw.memory.used_bytes as f64 / raw.memory.total_bytes as f64) * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };

        let cores = f64::from(raw.hardware.cpu_cores.max(1));
        let mut next_proc_map = HashMap::with_capacity(raw.processes.len());
        let mut proc_items = Vec::with_capacity(raw.processes.len());

        for proc in &raw.processes {
            let cpu_pct = match (self.prev_proc_cpu_ns.get(&proc.pid), elapsed_secs) {
                (Some(&prev_ns), Some(dt)) => {
                    let delta_ns = proc.cpu_time_ns.saturating_sub(prev_ns) as f64;
                    let pct = (delta_ns / (dt * 1_000_000_000.0) / cores) * 100.0;
                    pct.clamp(0.0, 100.0)
                }
                _ => 0.0,
            };
            next_proc_map.insert(proc.pid, proc.cpu_time_ns);
            proc_items.push(ProcessUsageItem {
                pid: proc.pid,
                name: proc.name.clone(),
                memory_bytes: proc.memory_bytes,
                cpu_percent: (cpu_pct * 10.0).round() / 10.0,
                executable_path: proc.executable_path.clone(),
                icon_url: None,
            });
        }
        self.prev_proc_cpu_ns = next_proc_map;

        let process_count = proc_items.len();
        proc_items.sort_by(|a, b| {
            b.memory_bytes
                .cmp(&a.memory_bytes)
                .then_with(|| b.cpu_percent.total_cmp(&a.cpu_percent))
        });
        proc_items.truncate(TOP_PROCESS_LIMIT);

        let (health_score, health_label, health_note) =
            evaluate_health(cpu_percent, memory_percent, &raw.volumes);

        SystemStatusSnapshot {
            hardware: raw.hardware,
            health_score,
            health_label,
            health_note,
            cpu_percent: (cpu_percent * 10.0).round() / 10.0,
            cpu_user_percent: (cpu_user_percent * 10.0).round() / 10.0,
            cpu_sys_percent: (cpu_sys_percent * 10.0).round() / 10.0,
            load_avg_1m: raw.load_avg_1m.map(|v| (v * 100.0).round() / 100.0),
            cpu_history: self.cpu_history.iter().copied().collect(),
            memory_used_bytes: raw.memory.used_bytes,
            memory_total_bytes: raw.memory.total_bytes,
            memory_percent: (memory_percent * 10.0).round() / 10.0,
            swap_used_bytes: raw.memory.swap_used_bytes,
            volumes: raw.volumes,
            net_rx_bytes_per_sec,
            net_tx_bytes_per_sec,
            net_interface: raw.network.interface_name,
            net_history_kib: self.net_history_kib.iter().copied().collect(),
            process_count,
            top_processes: proc_items,
            sample_duration_ms,
        }
    }
}

/// CLI 一次性采集入口：间隔 300ms 采样两次以获得准确的实时 CPU 与网络速率。
pub fn sample_once_with_rates() -> SystemStatusSnapshot {
    let mut sampler = MonitorSampler::new();
    let _ = sampler.sample();
    std::thread::sleep(Duration::from_millis(300));
    sampler.sample()
}

fn push_ring(buf: &mut VecDeque<f64>, val: f64) {
    if buf.len() >= HISTORY_LEN {
        buf.pop_front();
    }
    buf.push_back((val * 10.0).round() / 10.0);
}

fn compute_cpu_delta(prev: RawCpuTicks, curr: RawCpuTicks) -> (f64, f64, f64) {
    let d_user = curr.user.saturating_sub(prev.user);
    let d_sys = curr.system.saturating_sub(prev.system);
    let d_idle = curr.idle.saturating_sub(prev.idle);
    let total = d_user.saturating_add(d_sys).saturating_add(d_idle);
    if total == 0 {
        return (0.0, 0.0, 0.0);
    }
    let tf = total as f64;
    let user_pct = ((d_user as f64 / tf) * 100.0).clamp(0.0, 100.0);
    let sys_pct = ((d_sys as f64 / tf) * 100.0).clamp(0.0, 100.0);
    let active_pct = (user_pct + sys_pct).clamp(0.0, 100.0);
    (active_pct, user_pct, sys_pct)
}

/// 公开透明的综合健康度评分（完全由真实 CPU、内存、系统盘余量推算，零虚构指标）。
fn evaluate_health(
    cpu_pct: f64,
    mem_pct: f64,
    volumes: &[DiskVolumeInfo],
) -> (u8, String, String) {
    let mut score: f64 = 100.0;
    let mut notes = Vec::new();

    if cpu_pct > 85.0 {
        score -= 22.0;
        notes.push("CPU 处于高负载");
    } else if cpu_pct > 65.0 {
        score -= 10.0;
    }

    if mem_pct > 90.0 {
        score -= 26.0;
        notes.push("内存压力较高");
    } else if mem_pct > 80.0 {
        score -= 12.0;
        notes.push("内存占用偏高");
    } else if mem_pct > 70.0 {
        score -= 5.0;
    }

    if let Some(sys_vol) = volumes.iter().find(|v| v.is_system).or_else(|| volumes.first())
        && sys_vol.total_bytes > 0
    {
        let used_ratio = (sys_vol.used_bytes as f64 / sys_vol.total_bytes as f64) * 100.0;
        if used_ratio > 92.0 {
            score -= 28.0;
            notes.push("系统盘剩余空间紧张");
        } else if used_ratio > 85.0 {
            score -= 14.0;
            notes.push("系统盘空间偏满");
        }
    }

    let final_score = score.round().clamp(0.0, 100.0) as u8;
    let label = if final_score >= 85 {
        "状态极佳"
    } else if final_score >= 65 {
        "运行良好"
    } else {
        "建议关注"
    }
    .to_string();

    let note = if notes.is_empty() {
        "CPU、内存与系统盘均处于健康区间".to_string()
    } else {
        notes.join(" · ")
    };

    (final_score, label, note)
}

fn sample_platform_raw() -> RawSystemSample {
    #[cfg(target_os = "macos")]
    {
        mintdisk_platform_mac::sample_raw_system_state()
    }
    #[cfg(target_os = "windows")]
    {
        mintdisk_platform_win::sample_raw_system_state()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        RawSystemSample::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mintdisk_core::{RawMemorySample, RawProcessSample, SystemHardwareInfo};
    use std::path::PathBuf;

    #[test]
    fn computes_accurate_cpu_network_and_process_deltas() {
        let mut sampler = MonitorSampler::new();
        let make_sample = |u, s, i, rx, tx, proc_ns| RawSystemSample {
            hardware: SystemHardwareInfo {
                cpu_model: "Test CPU".to_string(),
                cpu_cores: 4,
                os_display: "TestOS".to_string(),
                arch: "x86_64".to_string(),
                total_memory_bytes: 16 * 1024 * 1024 * 1024,
                uptime_secs: 3600,
            },
            cpu_ticks: RawCpuTicks { user: u, system: s, idle: i },
            load_avg_1m: Some(1.25),
            memory: RawMemorySample {
                total_bytes: 16 * 1024 * 1024 * 1024,
                used_bytes: 8 * 1024 * 1024 * 1024,
                swap_used_bytes: 0,
            },
            volumes: vec![DiskVolumeInfo {
                name: "Sys".to_string(),
                mount_point: PathBuf::from("/"),
                total_bytes: 500_000_000_000,
                used_bytes: 200_000_000_000,
                available_bytes: 300_000_000_000,
                is_system: true,
            }],
            network: RawNetSample {
                rx_bytes: rx,
                tx_bytes: tx,
                interface_name: "Wi-Fi".to_string(),
            },
            processes: vec![RawProcessSample {
                pid: 42,
                name: "demo_worker".to_string(),
                memory_bytes: 256 * 1024 * 1024,
                cpu_time_ns: proc_ns,
                executable_path: None,
            }],
        };

        let first = sampler.process_raw(make_sample(100, 50, 850, 1000, 500, 1_000_000_000), None, 2);
        assert_eq!(first.cpu_percent, 0.0);
        assert_eq!(first.health_score, 100);

        let second = sampler.process_raw(
            make_sample(130, 70, 900, 11_000, 2_500, 3_000_000_000),
            Some(2.0),
            2,
        );
        // delta user=30, sys=20, idle=50 => total=100 => 50% CPU
        assert!((second.cpu_percent - 50.0).abs() < 0.01);
        assert_eq!(second.net_rx_bytes_per_sec, 5000);
        assert_eq!(second.net_tx_bytes_per_sec, 1000);
        // 2s CPU delta / (2s * 4 cores) = 25%
        assert!((second.top_processes[0].cpu_percent - 25.0).abs() < 0.2);
    }

    #[test]
    fn live_host_sample_returns_real_metrics() {
        let snap = sample_once_with_rates();
        assert!(snap.hardware.cpu_cores >= 1);
        assert!(snap.memory_total_bytes > 0);
        assert!(snap.health_score <= 100);
        assert!(snap.process_count > 0);
    }
}
