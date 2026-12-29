use mintdisk_analyzer::AnalysisReport;
use mintdisk_cleaner::CleanScanReport;
use mintdisk_core::RiskLevel;
use mintdisk_monitor::SystemStatusSnapshot;
use mintdisk_uninstaller::{AppInspectReport, AppListReport, MatchConfidence};

/// 将字节数格式化为易读单位（B / KiB / MiB / GiB / TiB）。
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: &[&str] = &["B", "KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut val = bytes as f64;
    let mut unit_idx = 0usize;
    while val >= 1024.0 && unit_idx + 1 < UNITS.len() {
        val /= 1024.0;
        unit_idx += 1;
    }
    format!("{val:.2} {}", UNITS[unit_idx])
}

pub fn print_analysis_report(report: &AnalysisReport, dir_limit: usize) {
    println!("=== MintDisk 磁盘空间分析（只读）===");
    println!("目标目录: {}", report.root_path.display());
    println!(
        "物理占用: {}（逻辑大小: {}）| 文件: {} | 目录: {} | 耗时: {} ms",
        format_bytes(report.total_physical_bytes),
        format_bytes(report.total_logical_bytes),
        report.total_files,
        report.total_dirs,
        report.duration_ms
    );

    if report.hardlink_dedup_count > 0
        || report.cloud_placeholder_count > 0
        || report.skipped_symlinks > 0
    {
        println!(
            "安全统计: 硬链接去重 {} 项 | 云端占位（未触发下载）{} 项 | 跳过符号链接/联接 {} 项",
            report.hardlink_dedup_count,
            report.cloud_placeholder_count,
            report.skipped_symlinks
        );
    }

    if report.cancelled {
        println!("提示: 扫描已中途取消，以下为已采集的部分结果。");
    }

    if report.access_denied_count > 0 {
        println!(
            "\n[权限提示] 有 {} 处目录/文件因权限受限已安全跳过（未计入 0 字节误报）。",
            report.access_denied_count
        );
        for sample in report.access_denied_samples.iter().take(5) {
            println!("  - 受限路径示例: {}", sample.display());
        }
        print_permission_guidance();
    }

    let children = report.children_of(0);
    if !children.is_empty() {
        println!("\n--- 一级子目录占用排行（Top {}）---", dir_limit.min(children.len()));
        let denom = report.total_physical_bytes.max(1) as f64;
        for child in children.iter().take(dir_limit) {
            let pct = (child.total_physical_bytes as f64 / denom) * 100.0;
            println!(
                "  [{pct:5.1}%] {:>10}  {}/  ({} 个文件)",
                format_bytes(child.total_physical_bytes),
                child.name,
                child.total_file_count
            );
        }
    }

    if !report.top_files.is_empty() {
        println!("\n--- 大文件排行（Top {}）---", report.top_files.len());
        for entry in &report.top_files {
            println!(
                "  {:>10}  {}",
                format_bytes(entry.physical_bytes),
                entry.path.display()
            );
        }
    }
}

pub fn print_clean_report(title: &str, report: &CleanScanReport) {
    println!("=== {title}（只读预演模式：未删除任何文件）===");
    println!(
        "共发现 {} 项 | 总可释放: {} | 默认推荐勾选: {} | 耗时: {} ms",
        report.candidates.len(),
        format_bytes(report.total_reclaimable_bytes),
        format_bytes(report.default_selected_bytes),
        report.duration_ms
    );

    if !report.protected_skipped.is_empty() {
        println!(
            "安全保护: 已跳过 {} 项命中白名单/受保护规则的路径",
            report.protected_skipped.len()
        );
    }

    if report.access_denied_count > 0 {
        println!(
            "[权限提示] 扫描过程中有 {} 处目录因权限受限被安全跳过。",
            report.access_denied_count
        );
        print_permission_guidance();
    }

    if report.candidates.is_empty() {
        println!("\n未发现符合条件的待清理条目。");
        return;
    }

    println!();
    for (idx, item) in report.candidates.iter().enumerate() {
        let badge = match (item.risk, item.default_selected) {
            (RiskLevel::Safe, true) => "[安全可清·默认勾]",
            (RiskLevel::Safe, false) => "[安全可清·未勾选]",
            (RiskLevel::Review, _) => "[需人工核对·不勾]",
            (RiskLevel::Caution, _) => "[高关注·手动复核]",
        };
        println!(
            "{:>3}. {} {:>10}  {}",
            idx + 1,
            badge,
            format_bytes(item.size_bytes),
            item.path.display()
        );
        println!("     原因: {}", item.reason);
    }
}

pub fn print_apps_report(report: &AppListReport, limit: usize) {
    println!("=== MintDisk 已安装应用清单（只读）===");
    println!(
        "共发现 {} 个应用 | 合计主程序体积: {} | 耗时: {} ms",
        report.apps.len(),
        format_bytes(report.total_size_bytes),
        report.duration_ms
    );
    if report.apps.is_empty() {
        println!("\n未检测到可管理的第三方应用。");
        return;
    }
    println!();
    for (idx, app) in report.apps.iter().take(limit).enumerate() {
        let ver = app.version.as_deref().unwrap_or("-");
        println!(
            "{:>3}. {:>10}  {} (v{})",
            idx + 1,
            format_bytes(app.size_bytes),
            app.name,
            ver
        );
    }
    if report.apps.len() > limit {
        println!("... 其余 {} 个应用可用 --limit 或 --json 查看", report.apps.len() - limit);
    }
}

pub fn print_app_inspect_report(report: &AppInspectReport) {
    println!(
        "=== MintDisk 应用残留预览：{}（只读：未删除任何文件）===",
        report.app.name
    );
    println!(
        "条目总数: {} | 合计体积: {}（其中关联残留: {}）| 耗时: {} ms",
        report.items.len(),
        format_bytes(report.total_bytes),
        format_bytes(report.residual_bytes),
        report.duration_ms
    );
    if !report.protected_skipped.is_empty() {
        println!(
            "安全拦截跳过: {} 项命中受保护规则或白名单",
            report.protected_skipped.len()
        );
    }
    println!();
    for (idx, item) in report.items.iter().enumerate() {
        let conf = match item.confidence {
            MatchConfidence::Exact => "精确",
            MatchConfidence::High => "高置信",
            MatchConfidence::Medium => "中置信",
        };
        let sel = if item.default_selected { "默认勾" } else { "不勾选" };
        println!(
            "{:>3}. [{} · {} · {}] {:>10}  {}",
            idx + 1,
            item.kind_label,
            conf,
            sel,
            format_bytes(item.size_bytes),
            item.path.display()
        );
        println!("     依据: {}", item.reason);
    }
}

pub fn print_status_snapshot(snap: &SystemStatusSnapshot) {
    println!("=== MintDisk 实时系统状态（按需采样 · 零常驻）===");
    println!(
        "系统健康: {} / 100（{}）— {}",
        snap.health_score, snap.health_label, snap.health_note
    );
    println!(
        "硬件信息: {} ({} 核) · {} ({})",
        snap.hardware.cpu_model, snap.hardware.cpu_cores, snap.hardware.os_display, snap.hardware.arch
    );
    println!(
        "处理器  : {:.1}%（用户 {:.1}% · 系统 {:.1}%）{}",
        snap.cpu_percent,
        snap.cpu_user_percent,
        snap.cpu_sys_percent,
        snap.load_avg_1m
            .map(|l| format!(" · 1 分钟负载 {l:.2}"))
            .unwrap_or_default()
    );
    println!(
        "物理内存: {} / {} ({:.1}%){}",
        format_bytes(snap.memory_used_bytes),
        format_bytes(snap.memory_total_bytes),
        snap.memory_percent,
        if snap.swap_used_bytes > 0 {
            format!(" · 交换空间 {}", format_bytes(snap.swap_used_bytes))
        } else {
            String::new()
        }
    );
    println!(
        "实时网络: ↓ {}/s  ↑ {}/s（{}）",
        format_bytes(snap.net_rx_bytes_per_sec),
        format_bytes(snap.net_tx_bytes_per_sec),
        snap.net_interface
    );
    for vol in &snap.volumes {
        let pct = if vol.total_bytes > 0 {
            (vol.used_bytes as f64 / vol.total_bytes as f64) * 100.0
        } else {
            0.0
        };
        println!(
            "磁盘卷  : {} — 已用 {} / {} ({:.0}%，余 {})",
            vol.name,
            format_bytes(vol.used_bytes),
            format_bytes(vol.total_bytes),
            pct,
            format_bytes(vol.available_bytes)
        );
    }
    if !snap.top_processes.is_empty() {
        println!("\n--- Top 活跃进程（共 {} 个进程）---", snap.process_count);
        for proc in snap.top_processes.iter().take(10) {
            println!(
                "  PID {:>6}  {:>10}  {:>5.1}% CPU  {}",
                proc.pid,
                format_bytes(proc.memory_bytes),
                proc.cpu_percent,
                proc.name
            );
        }
    }
}

fn print_permission_guidance() {
    #[cfg(target_os = "macos")]
    {
        println!(
            "  建议: 如需完整扫描 ~/Library 等受保护目录，请在「系统设置 → 隐私与安全性 → 完全磁盘访问权限」中授权 MintDisk（或终端）。"
        );
        println!(
            "  设置深链: {}",
            mintdisk_platform_mac::FULL_DISK_ACCESS_SETTINGS_URL
        );
    }
    #[cfg(target_os = "windows")]
    {
        println!(
            "  说明: 遇到需要管理员权限的系统目录时，MintDisk 默认以普通权限安全跳过，绝不强行提权或崩溃。"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::format_bytes;

    #[test]
    fn formats_bytes_cleanly() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1024), "1.00 KiB");
        assert_eq!(format_bytes(1024 * 1024), "1.00 MiB");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.00 GiB");
    }
}
