(() => {
  "use strict";

  const RING_CIRCUMFERENCE = 2 * Math.PI * 14.5;

  function postCommand(cmd) {
    if (window.ipc && typeof window.ipc.postMessage === "function") {
      window.ipc.postMessage(JSON.stringify(cmd));
    }
  }

  function escapeHtml(str) {
    return String(str ?? "")
      .replaceAll("&", "&amp;")
      .replaceAll("<", "&lt;")
      .replaceAll(">", "&gt;")
      .replaceAll('"', "&quot;")
      .replaceAll("'", "&#39;");
  }

  function formatBytes(bytes) {
    const n = Number(bytes) || 0;
    if (n < 1024) return `${n} B`;
    const units = ["KB", "MB", "GB", "TB"];
    let val = n / 1024;
    let idx = 0;
    while (val >= 1024 && idx < units.length - 1) {
      val /= 1024;
      idx += 1;
    }
    return `${val >= 100 ? val.toFixed(0) : val.toFixed(1)} ${units[idx]}`;
  }

  function formatRate(bytesPerSec) {
    const n = Number(bytesPerSec) || 0;
    if (n < 1024) return `${n} B/s`;
    if (n < 1024 * 1024) return `${(n / 1024).toFixed(n < 10240 ? 1 : 0)} KB/s`;
    return `${(n / (1024 * 1024)).toFixed(1)} MB/s`;
  }

  function formatUptime(secs) {
    const total = Math.max(0, Math.floor(Number(secs) || 0));
    const days = Math.floor(total / 86400);
    const hours = Math.floor((total % 86400) / 3600);
    const mins = Math.floor((total % 3600) / 60);
    if (days > 0) return `已运行 ${days}天 ${hours}小时`;
    if (hours > 0) return `已运行 ${hours}小时 ${mins}分`;
    return `已运行 ${Math.max(1, mins)}分钟`;
  }

  function applyTheme(themeMode) {
    let effective = themeMode;
    if (effective !== "light" && effective !== "dark") {
      effective = window.matchMedia("(prefers-color-scheme: light)").matches ? "light" : "dark";
    }
    document.documentElement.setAttribute("data-theme", effective);
    const logo = document.getElementById("pop-logo");
    if (logo) {
      logo.src = effective === "light" ? "./capybara-light.png" : "./capybara-dark.png";
    }
  }

  function setBarSeverity(el, percent) {
    if (!el) return;
    el.classList.remove("warn", "crit");
    if (percent >= 85) el.classList.add("crit");
    else if (percent >= 70) el.classList.add("warn");
  }

  function renderSparkline(history) {
    const lineEl = document.getElementById("cpu-spark-line");
    const areaEl = document.getElementById("cpu-spark-area");
    if (!lineEl || !areaEl) return;

    const raw = Array.isArray(history) && history.length > 0 ? history.slice(-24) : [0, 0];
    const values = raw.length === 1 ? [raw[0], raw[0]] : raw;
    const w = 144;
    const h = 30;
    const padY = 3;
    const maxVal = Math.max(30, ...values);

    const pts = values.map((v, idx) => {
      const x = (idx / (values.length - 1)) * w;
      const clamped = Math.max(0, Math.min(100, Number(v) || 0));
      const y = h - padY - (clamped / maxVal) * (h - padY * 2);
      return [x, y];
    });

    const lineD = pts
      .map((p, i) => `${i === 0 ? "M" : "L"}${p[0].toFixed(1)},${p[1].toFixed(1)}`)
      .join(" ");
    const areaD = `${lineD} L${w},${h} L0,${h} Z`;

    lineEl.setAttribute("d", lineD);
    areaEl.setAttribute("d", areaD);
  }

  function renderSnapshot(snap) {
    if (!snap) return;

    // 硬件摘要与运行时间
    const hw = snap.hardware || {};
    const hwParts = [];
    if (hw.cpu_model) hwParts.push(hw.cpu_model);
    if (hw.cpu_cores) hwParts.push(`${hw.cpu_cores} 核`);
    document.getElementById("pop-hw").textContent =
      hwParts.join(" · ") || hw.os_display || "实时系统监控";

    // 健康环与摘要
    const score = Math.max(0, Math.min(100, Number(snap.health_score) || 0));
    const arc = document.getElementById("health-ring-arc");
    const offset = RING_CIRCUMFERENCE * (1 - score / 100);
    arc.style.strokeDasharray = RING_CIRCUMFERENCE.toFixed(2);
    arc.style.strokeDashoffset = offset.toFixed(2);
    arc.style.stroke = score >= 80 ? "var(--mint)" : score >= 60 ? "var(--amber)" : "var(--danger)";
    document.getElementById("health-score").textContent = String(score);
    document.getElementById("health-label").textContent = snap.health_label || "状态良好";
    document.getElementById("health-uptime").textContent = formatUptime(hw.uptime_secs);
    document.getElementById("health-note").textContent = snap.health_note || "各项资源运行平稳";

    // CPU
    const cpuPct = Math.max(0, Math.min(100, Number(snap.cpu_percent) || 0));
    const userPct = Math.max(0, Math.min(100, Number(snap.cpu_user_percent) || 0));
    const sysPct = Math.max(0, Math.min(100, Number(snap.cpu_sys_percent) || 0));
    document.getElementById("cpu-percent").textContent = `${Math.round(cpuPct)}%`;
    document.getElementById("cpu-meta").textContent =
      `用户 ${userPct.toFixed(0)}% · 系统 ${sysPct.toFixed(0)}%`;
    renderSparkline(snap.cpu_history);

    // 内存
    const memPct = Math.max(0, Math.min(100, Number(snap.memory_percent) || 0));
    document.getElementById("mem-percent").textContent = `${Math.round(memPct)}%`;
    const memBar = document.getElementById("mem-bar-fill");
    memBar.style.width = `${memPct.toFixed(1)}%`;
    setBarSeverity(memBar, memPct);
    document.getElementById("mem-meta").textContent =
      `${formatBytes(snap.memory_used_bytes)} / ${formatBytes(snap.memory_total_bytes)}`;
    const swap = Number(snap.swap_used_bytes) || 0;
    document.getElementById("mem-swap").textContent =
      swap > 0 ? `交换空间 ${formatBytes(swap)}` : `活跃进程 ${snap.process_count || 0} 个`;

    // 主系统磁盘
    const vols = Array.isArray(snap.volumes) ? snap.volumes : [];
    const primary = vols.find((v) => v.is_system) || vols[0];
    if (primary && primary.total_bytes > 0) {
      const usedPct = Math.max(
        0,
        Math.min(100, (Number(primary.used_bytes) / Number(primary.total_bytes)) * 100),
      );
      document.getElementById("disk-name").textContent = primary.name || "系统磁盘";
      document.getElementById("disk-pct").textContent = `${Math.round(usedPct)}%`;
      document.getElementById("disk-avail").textContent =
        `可用 ${formatBytes(primary.available_bytes)}`;
      const diskBar = document.getElementById("disk-bar-fill");
      diskBar.style.width = `${usedPct.toFixed(1)}%`;
      setBarSeverity(diskBar, usedPct);
    }

    // 实时网络
    document.getElementById("net-iface").textContent = snap.net_interface || "默认网卡";
    document.getElementById("net-rx").textContent = formatRate(snap.net_rx_bytes_per_sec);
    document.getElementById("net-tx").textContent = formatRate(snap.net_tx_bytes_per_sec);

    // 活跃进程 Top 4
    const procs = Array.isArray(snap.top_processes) ? snap.top_processes.slice(0, 4) : [];
    const listEl = document.getElementById("proc-list");
    if (procs.length === 0) {
      listEl.innerHTML = `<li class="proc-empty">暂无活跃进程数据</li>`;
    } else {
      listEl.innerHTML = procs
        .map((p) => {
          const name = String(p.name || "未知进程");
          const initial = escapeHtml(name.trim().charAt(0).toUpperCase() || "•");
          const cpu = Number(p.cpu_percent) || 0;
          const cpuClass = cpu >= 50 ? "very-hot" : cpu >= 20 ? "hot" : "";
          const iconHtml = p.icon_url
            ? `<img class="proc-icon-img" src="${escapeHtml(p.icon_url)}" alt="" data-fallback="${initial}" />`
            : initial;
          return `
            <li class="proc-row">
              <span class="proc-icon-slot">${iconHtml}</span>
              <span class="proc-name" title="${escapeHtml(name)}">${escapeHtml(name)}</span>
              <span class="proc-mem num">${escapeHtml(formatBytes(p.memory_bytes))}</span>
              <span class="proc-cpu num ${cpuClass}">${cpu.toFixed(1)}%</span>
            </li>
          `;
        })
        .join("");

      listEl.querySelectorAll(".proc-icon-img").forEach((img) => {
        img.addEventListener("error", () => {
          const slot = img.parentElement;
          if (slot) {
            slot.textContent = img.getAttribute("data-fallback") || "•";
          }
        });
      });
    }
  }

  window.__MINTDISK_RECEIVE__ = function (evt) {
    if (!evt || typeof evt !== "object") return;
    if (evt.type === "popover_init") {
      if (evt.os === "windows") {
        document.documentElement.classList.add("os-windows");
      } else if (evt.os === "macos") {
        document.documentElement.classList.add("os-macos");
      }
      applyTheme(evt.theme);
      return;
    }
    if (evt.type === "monitor_snapshot") {
      renderSnapshot(evt.snapshot);
    }
  };

  document.addEventListener("DOMContentLoaded", () => {
    const initialTheme = document.documentElement.getAttribute("data-theme") || "dark";
    applyTheme(initialTheme);

    document.getElementById("btn-open-main").addEventListener("click", () => {
      postCommand({ type: "open_main_window", tab: null });
    });
    document.getElementById("btn-open-status").addEventListener("click", () => {
      postCommand({ type: "open_main_window", tab: "status" });
    });
    document.getElementById("btn-go-analyze").addEventListener("click", () => {
      postCommand({ type: "open_main_window", tab: "analyze" });
    });
    document.getElementById("btn-go-clean").addEventListener("click", () => {
      postCommand({ type: "open_main_window", tab: "clean" });
    });
    document.getElementById("btn-quit-app").addEventListener("click", () => {
      postCommand({ type: "quit_app" });
    });

    document.addEventListener("keydown", (e) => {
      if (e.key === "Escape") {
        postCommand({ type: "close_popover" });
      }
    });

    postCommand({ type: "init_popover" });
  });
})();
