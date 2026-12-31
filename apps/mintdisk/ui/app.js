(() => {
  "use strict";

  // 严禁在 render*() 中覆写静态表单输入框的值；所有勾选状态由独立集合维护
  const state = {
    activeTab: "analyze",
    analyzeSubView: "treemap", // "treemap" | "topfiles"
    initialized: false,
    os: "macos",
    arch: "",
    version: "0.2.1",
    trashLabel: "废纸篓",
    homeDir: "",
    dataDir: "",
    logsDir: "",
    fdaSettingsUrl: null,
    isInstalledMode: false,
    uninstallMode: "portable",
    selfUninstallConfirmOpen: false,
    selfUninstalling: false,
    volumes: [],
    quickTargets: [],
    config: {
      theme: "dark",
      active_project_days: 7,
      old_installer_days: 30,
      check_updates_on_launch: true,
      whitelist: { entries: [] },
    },
    update: {
      checking: false,
      downloading: false,
      result: null,
      progress: null,
      downloaded: null,
    },
    // 智能清理 & 项目清理的轻量选项（独立于渲染，避免重绘丢失）
    cleanOpts: {
      includeCaches: true,
      includeInstallers: true,
      installerDays: 30,
    },
    purgeOpts: {
      activeDays: 7,
      includeXcode: true,
    },
    scanningScope: null,
    analyzeProgress: null,
    analyzeView: null,
    purgeReport: null,
    cleanReport: null,
    appsReport: null,
    appsLoaded: false,
    uninstallSort: "size", // "size" | "name"
    expandedAppIds: new Set(),
    appInspects: new Map(), // appId -> AppInspectReport
    loadingAppIds: new Set(),
    statusSnapshot: null,
    statusProcSort: "mem", // "mem" | "cpu"
    diagnosticsReport: "",
    appLogs: [],
    opLogs: [],
    selected: {
      analyze: new Map(), // path -> { path, size_bytes }
      purge: new Map(),
      clean: new Map(),
      uninstall: new Map(),
    },
    errors: {
      global: null,
      analyze: null,
      purge: null,
      clean: null,
      uninstall: null,
      status: null,
      whitelist: null,
      diagnostics: null,
    },
    notices: {
      analyze: null,
      purge: null,
      clean: null,
      uninstall: null,
      whitelist: null,
      diagnostics: null,
    },
    pendingConfirm: null,
    treemapObserver: null,
  };

  // =========================================================================
  // IPC 与基础格式化工具
  // =========================================================================
  function postCommand(cmd) {
    if (window.ipc && typeof window.ipc.postMessage === "function") {
      window.ipc.postMessage(JSON.stringify(cmd));
      return true;
    }
    return false;
  }

  function formatBytes(bytes) {
    const n = Number(bytes) || 0;
    const units = ["B", "KiB", "MiB", "GiB", "TiB"];
    if (n < 1024) return `${n} B`;
    let val = n;
    let idx = 0;
    while (val >= 1024 && idx + 1 < units.length) {
      val /= 1024;
      idx += 1;
    }
    const digits = val >= 100 ? 1 : 2;
    return `${val.toFixed(digits)} ${units[idx]}`;
  }

  function escapeHtml(text) {
    return String(text ?? "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#39;");
  }

  function shortenPath(rawPath) {
    if (!rawPath) return "";
    const str = String(rawPath);
    if (state.homeDir && str.startsWith(state.homeDir)) {
      const rest = str.slice(state.homeDir.length);
      if (!rest) return "~";
      if (rest.startsWith("/") || rest.startsWith("\\")) {
        return `~${rest}`;
      }
    }
    return str;
  }

  function baseName(rawPath) {
    if (!rawPath) return "";
    const trimmed = String(rawPath).replace(/[\\/]+$/, "");
    const parts = trimmed.split(/[\\/]/);
    return parts[parts.length - 1] || trimmed;
  }

  function parentDir(rawPath) {
    if (!rawPath) return "";
    const trimmed = String(rawPath).replace(/[\\/]+$/, "");
    const idx = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"));
    return idx > 0 ? trimmed.slice(0, idx) : trimmed;
  }

  async function copyText(text, scope, okMsg) {
    try {
      if (navigator.clipboard && navigator.clipboard.writeText) {
        await navigator.clipboard.writeText(text);
      } else {
        const ta = document.createElement("textarea");
        ta.value = text;
        ta.style.position = "fixed";
        ta.style.opacity = "0";
        document.body.appendChild(ta);
        ta.select();
        document.execCommand("copy");
        document.body.removeChild(ta);
      }
      if (scope && okMsg) {
        state.notices[scope] = { tone: "info", text: okMsg };
        renderBanners(scope);
      }
    } catch (err) {
      if (scope) {
        state.errors[scope] = `复制到剪贴板失败: ${err && err.message ? err.message : err}`;
        renderBanners(scope);
      }
    }
  }

  // =========================================================================
  // 图标集合（统一 1.7px 精致描边）
  // =========================================================================
  const ICON_SUN =
    '<svg viewBox="0 0 20 20" width="15" height="15" fill="none" stroke="currentColor" stroke-width="1.7"><circle cx="10" cy="10" r="3.4" /><path d="M10 2.5v2M10 15.5v2M2.5 10h2M15.5 10h2M4.7 4.7l1.4 1.4M13.9 13.9l1.4 1.4M15.3 4.7l-1.4 1.4M6.1 13.9l-1.4 1.4" stroke-linecap="round" /></svg>';
  const ICON_MOON =
    '<svg viewBox="0 0 20 20" width="15" height="15" fill="none" stroke="currentColor" stroke-width="1.7"><path d="M15.8 12.6A6.5 6.5 0 0 1 7.4 4.2a6.6 6.6 0 1 0 8.4 8.4z" stroke-linejoin="round" /></svg>';
  const ICON_FOLDER =
    '<svg viewBox="0 0 18 18" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.5" aria-hidden="true"><path d="M2.5 5.2A1.7 1.7 0 0 1 4.2 3.5h3.1l1.5 1.7h5A1.7 1.7 0 0 1 15.5 6.9v6.4a1.7 1.7 0 0 1-1.7 1.7H4.2a1.7 1.7 0 0 1-1.7-1.7V5.2z" stroke-linejoin="round" /></svg>';
  const ICON_GRID =
    '<svg viewBox="0 0 18 18" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.5" aria-hidden="true"><rect x="3" y="3" width="4.8" height="4.8" rx="1.2" /><rect x="10.2" y="3" width="4.8" height="4.8" rx="1.2" /><rect x="3" y="10.2" width="4.8" height="4.8" rx="1.2" /><rect x="10.2" y="10.2" width="4.8" height="4.8" rx="1.2" /></svg>';
  const ICON_LOCK =
    '<svg viewBox="0 0 16 16" width="12" height="12" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true"><rect x="3.5" y="7" width="9" height="6.5" rx="1.6" /><path d="M5.5 7V5.3a2.5 2.5 0 0 1 5 0V7" /></svg>';
  const ICON_CHEVRON =
    '<svg viewBox="0 0 16 16" width="13" height="13" fill="none" stroke="currentColor" stroke-width="1.7" aria-hidden="true"><path d="M6 3.5L10.5 8 6 12.5" stroke-linecap="round" stroke-linejoin="round" /></svg>';
  const ICON_DRIVE =
    '<svg viewBox="0 0 18 18" width="15" height="15" fill="none" stroke="currentColor" stroke-width="1.5" aria-hidden="true"><rect x="2.5" y="4" width="13" height="10" rx="2.4" /><path d="M2.5 10.8h13" /><circle cx="12.5" cy="12.4" r="0.8" fill="currentColor" stroke="none" /></svg>';
  const ICON_REFRESH =
    '<svg viewBox="0 0 18 18" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true"><path d="M14.5 9a5.5 5.5 0 1 1-1.4-3.7" stroke-linecap="round" /><path d="M14.5 3.5v2.7h-2.7" stroke-linecap="round" stroke-linejoin="round" /></svg>';

  // 与桌面图标 100% 同源的高精度水豚剪影（自适应深浅色、零毛边无方底框）
  const HERO_CAPY_SVG = `
    <img class="capy-mark capy-mark-dark" src="./capybara-dark.png" width="84" height="84" alt="" />
    <img class="capy-mark capy-mark-light" src="./capybara-light.png" width="84" height="84" alt="" />`;

  // =========================================================================
  // 主题与顶部滑动胶囊指示器
  // =========================================================================
  function resolveEffectiveTheme(mode) {
    if (mode === "light" || mode === "dark") return mode;
    const prefersDark =
      window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches;
    return prefersDark ? "dark" : "light";
  }

  function syncNativeWindowChrome() {
    const effective = document.documentElement.getAttribute("data-theme") || "dark";
    const styles = getComputedStyle(document.documentElement);
    const titlebarBg = styles.getPropertyValue("--titlebar-bg").trim() || null;
    const titlebarFg = styles.getPropertyValue("--titlebar-fg").trim() || null;
    postCommand({
      type: "sync_window_theme",
      effective,
      titlebar_bg: titlebarBg,
      titlebar_fg: titlebarFg,
    });
  }

  function applyTheme(mode) {
    const effective = resolveEffectiveTheme(mode);
    document.documentElement.setAttribute("data-theme", effective);
    const iconWrap = document.getElementById("theme-icon-wrap");
    if (iconWrap) {
      iconWrap.innerHTML = effective === "dark" ? ICON_MOON : ICON_SUN;
    }
    syncNativeWindowChrome();
  }

  function updatePillIndicator(instant) {
    const nav = document.getElementById("pill-nav");
    const indicator = document.getElementById("pill-nav-indicator");
    const activeBtn = nav && nav.querySelector(".pill-tab.active");
    if (!nav || !indicator || !activeBtn) return;

    if (instant) {
      indicator.classList.add("no-anim");
    }
    const navRect = nav.getBoundingClientRect();
    const btnRect = activeBtn.getBoundingClientRect();
    const offsetX = btnRect.left - navRect.left - 5;
    indicator.style.width = `${btnRect.width}px`;
    indicator.style.transform = `translateX(${offsetX}px)`;
    if (instant) {
      // 强制一次回流后恢复后续切换动画
      void indicator.offsetWidth;
      indicator.classList.remove("no-anim");
    }
  }

  // 原生应用图标平滑加载同步（命中缓存的图标立即无闪烁显示，缺失图标自动隐去退回字母徽标）
  function syncLoadedNativeIcons(root) {
    if (!root) return;
    root.querySelectorAll("img.app-icon-img, img.proc-icon-img").forEach((img) => {
      const wrap = img.closest(".app-icon-wrap, .proc-icon-wrap");
      if (!wrap) return;
      if (img.complete && img.naturalWidth > 0) {
        wrap.classList.add("icon-loaded");
      }
    });
  }

  function switchTab(tab) {
    if (state.activeTab === tab) return;
    const prevTab = state.activeTab;
    if (state.scanningScope && state.scanningScope !== tab) {
      postCommand({ type: "cancel_scan" });
    }
    // 严格遵守零后台常驻原则：切离「系统状态」页立即停止采样线程
    if (prevTab === "status" && tab !== "status") {
      postCommand({ type: "stop_monitor" });
    }
    state.activeTab = tab;
    document.documentElement.setAttribute("data-tab", tab);
    syncNativeWindowChrome();

    document.querySelectorAll(".pill-tab").forEach((btn) => {
      btn.classList.toggle("active", btn.dataset.tab === tab);
    });
    document.querySelectorAll(".panel").forEach((panel) => {
      panel.classList.toggle("active", panel.dataset.panel === tab);
    });

    updatePillIndicator(false);

    if (tab === "diagnostics") {
      postCommand({ type: "load_diagnostics" });
    } else if (tab === "uninstall" && !state.appsLoaded && !state.scanningScope) {
      triggerListApps();
    } else if (tab === "status") {
      renderStatusPanel();
      postCommand({ type: "start_monitor" });
    } else if (tab === "analyze" && state.analyzeView && state.analyzeSubView === "treemap") {
      requestAnimationFrame(() => layoutTreemapInStage());
    }
    renderSelectionActionBar();
  }

  // =========================================================================
  // 报错、提示与扫描进度
  // =========================================================================
  function renderBanners(scope) {
    const errSlot = document.getElementById(`${scope}-error-slot`);
    if (errSlot) {
      const errMsg = state.errors[scope];
      if (errMsg) {
        errSlot.innerHTML = `
          <div class="banner banner-error" role="alert">
            <div class="banner-text"><strong>错误：</strong>${escapeHtml(errMsg)}</div>
            <div class="banner-actions">
              <button class="btn btn-xs btn-subtle" type="button" data-copy-error="${scope}">复制报错</button>
              <button class="btn btn-xs btn-ghost" type="button" data-dismiss-error="${scope}">关闭</button>
            </div>
          </div>`;
      } else {
        errSlot.innerHTML = "";
      }
    }

    const noticeSlot = document.getElementById(`${scope}-notice-slot`);
    if (noticeSlot) {
      const notice = state.notices[scope];
      if (notice) {
        const toneClass = notice.tone === "warn" ? "banner-warn" : "banner-info";
        noticeSlot.innerHTML = `
          <div class="banner ${toneClass}">
            <div class="banner-text">${escapeHtml(notice.text)}</div>
            <div class="banner-actions">
              <button class="btn btn-xs btn-ghost" type="button" data-dismiss-notice="${scope}">知道了</button>
            </div>
          </div>`;
      } else {
        noticeSlot.innerHTML = "";
      }
    }
  }

  function renderScanControls(scope) {
    const isRunning = state.scanningScope === scope;
    const anyRunning = Boolean(state.scanningScope);
    document
      .querySelectorAll("[data-start-analyze], [data-start-clean], [data-start-purge], [data-rescan-scope], [data-refresh-apps], #btn-uninstall-refresh")
      .forEach((el) => {
        el.disabled = anyRunning;
      });

    const progSlot = document.getElementById(`${scope}-progress-slot`);
    if (!progSlot) return;

    if (!isRunning) {
      progSlot.classList.add("hidden");
      progSlot.innerHTML = "";
      return;
    }

    progSlot.classList.remove("hidden");
    let detail = "正在只读并发扫描，绝不修改任何文件…";
    if (scope === "analyze" && state.analyzeProgress) {
      const p = state.analyzeProgress;
      detail = `已扫描 ${p.scanned_files.toLocaleString()} 个文件 · ${p.scanned_dirs.toLocaleString()} 个目录 · 本地物理占用 ${formatBytes(p.total_physical_bytes)}`;
    } else if (scope === "purge") {
      detail = "正在按项目标志文件扫描构建产物，自动跳过白名单与符号链接…";
    } else if (scope === "clean") {
      detail = "正在只读预演旧安装包与明确安全的用户级缓存…";
    } else if (scope === "uninstall") {
      detail = "正在只读枚举本机已安装应用并统计体积…";
    }

    progSlot.innerHTML = `
      <div class="progress-strip">
        <div class="progress-row">
          <span class="num">${escapeHtml(detail)}</span>
          <button class="btn btn-xs btn-danger-soft" type="button" data-stop-scan="1">立即停止</button>
        </div>
        <div class="progress-track"><div class="progress-bar-indeterminate"></div></div>
      </div>`;
  }

  // =========================================================================
  // 原创极地精密圆盘 SVG（带 24 道精密刻度线 + 光学高亮弧端，拒绝扁平进度条感）
  // =========================================================================
  function buildGlacierDialSvg(percent, sizePx, strokeWidth, showTicks) {
    const pct = Math.max(0, Math.min(100, Number(percent) || 0));
    const pad = showTicks ? 12 : 8;
    const r = (sizePx - strokeWidth * 2 - pad * 2) / 2;
    const cx = sizePx / 2;
    const cy = sizePx / 2;
    const circum = 2 * Math.PI * r;
    const dashOffset = circum * (1 - pct / 100);
    const outerR = r + (showTicks ? 9 : 6);
    const innerR = r - (showTicks ? 8 : 6);

    let ticksHtml = "";
    if (showTicks) {
      const count = 36;
      const parts = [];
      for (let i = 0; i < count; i += 1) {
        const deg = (i * 360) / count;
        const rad = ((deg - 90) * Math.PI) / 180;
        const isMajor = i % 3 === 0;
        const r1 = outerR - (isMajor ? 4 : 2);
        const r2 = outerR + (isMajor ? 2 : 0.5);
        const x1 = cx + Math.cos(rad) * r1;
        const y1 = cy + Math.sin(rad) * r1;
        const x2 = cx + Math.cos(rad) * r2;
        const y2 = cy + Math.sin(rad) * r2;
        const lit = (i / count) * 100 <= pct;
        parts.push(
          `<line x1="${x1.toFixed(1)}" y1="${y1.toFixed(1)}" x2="${x2.toFixed(1)}" y2="${y2.toFixed(1)}" stroke="${
            lit ? "var(--accent)" : "var(--border-strong)"
          }" stroke-opacity="${lit ? (isMajor ? "0.85" : "0.45") : isMajor ? "0.5" : "0.24"}" stroke-width="${isMajor ? 1.5 : 1}" stroke-linecap="round" />`,
        );
      }
      ticksHtml = parts.join("");
    }

    const endRad = (((pct / 100) * 360 - 90) * Math.PI) / 180;
    const tipX = cx + Math.cos(endRad) * r;
    const tipY = cy + Math.sin(endRad) * r;
    const tipDot =
      pct > 2 && pct < 100 && showTicks
        ? `<circle cx="${tipX.toFixed(1)}" cy="${tipY.toFixed(1)}" r="${(strokeWidth * 0.55).toFixed(1)}" fill="#ccfbf1" />`
        : "";

    return `
      <svg class="glacier-dial-svg" viewBox="0 0 ${sizePx} ${sizePx}" width="${sizePx}" height="${sizePx}" aria-hidden="true">
        <defs>
          <linearGradient id="glacierArcGrad-${sizePx}-${showTicks ? 1 : 0}" x1="0%" y1="0%" x2="100%" y2="100%">
            <stop offset="0%" stop-color="#a7f3d0" />
            <stop offset="48%" stop-color="#5eead4" />
            <stop offset="100%" stop-color="#0d9488" />
          </linearGradient>
        </defs>
        ${ticksHtml}
        <circle cx="${cx}" cy="${cy}" r="${innerR}" fill="none" stroke="var(--border-hairline)" stroke-width="1" />
        <circle cx="${cx}" cy="${cy}" r="${r}" fill="none" stroke="var(--surface-card-strong)" stroke-width="${strokeWidth}" />
        <circle cx="${cx}" cy="${cy}" r="${r}" fill="none" stroke="url(#glacierArcGrad-${sizePx}-${showTicks ? 1 : 0})" stroke-width="${strokeWidth}"
          stroke-linecap="round"
          stroke-dasharray="${circum.toFixed(2)}"
          stroke-dashoffset="${dashOffset.toFixed(2)}"
          transform="rotate(-90 ${cx} ${cy})" />
        ${tipDot}
      </svg>`;
  }

  function findActiveVolumeForPath(targetPath) {
    if (!state.volumes.length) return null;
    const norm = String(targetPath || "").toLowerCase();
    // 优先匹配最长挂载前缀，避免 C:\ 以外匹配错盘
    let best = null;
    for (const v of state.volumes) {
      const mp = String(v.mount_point || "").toLowerCase();
      if (mp && norm.startsWith(mp)) {
        if (!best || mp.length > String(best.mount_point || "").length) {
          best = v;
        }
      }
    }
    return best || state.volumes.find((v) => v.is_system) || state.volumes[0];
  }

  // =========================================================================
  // 1. 磁盘分析视图（启动实时磁盘卷总览 + 扫描后交互式矩形树图）
  // =========================================================================
  function getAnalyzeTargetPath() {
    const input = document.getElementById("analyze-path-input");
    return (input && input.value.trim()) || state.homeDir || "";
  }

  function setAnalyzeTargetPath(path) {
    const input = document.getElementById("analyze-path-input");
    if (input) input.value = path;
  }

  function renderAnalyzeHero() {
    const container = document.getElementById("analyze-content");
    if (!container) return;

    const currentPath = getAnalyzeTargetPath();
    const activeVol = findActiveVolumeForPath(currentPath);
    const usedPct =
      activeVol && activeVol.total_bytes > 0
        ? Math.round((activeVol.used_bytes / activeVol.total_bytes) * 100)
        : 0;

    const orbInner = activeVol
      ? `<div class="glacier-orb-center">
           <span class="glacier-orb-pct num">${usedPct}%</span>
           <span class="glacier-orb-caption">${escapeHtml(activeVol.name)}</span>
         </div>`
      : `<div class="glacier-orb-center">
           <div class="hero-capy-emblem" style="width:72px;height:72px;">${HERO_CAPY_SVG}</div>
         </div>`;

    const headline = "透视磁盘真实物理占用";
    const subline =
      "只读并发扫描 · 硬链接自动去重 · 绝不触发云盘占位文件下载";

    const singleVol = state.volumes.length === 1;
    const volumesHtml =
      state.volumes.length > 0
        ? `<div class="volumes-row">
            ${state.volumes
              .map((vol) => {
                const pct =
                  vol.total_bytes > 0
                    ? Math.min(100, Math.round((vol.used_bytes / vol.total_bytes) * 100))
                    : 0;
                const isSelected = activeVol && vol.mount_point === activeVol.mount_point;
                const rightTopLabel = singleVol
                  ? `余 ${formatBytes(vol.available_bytes)}`
                  : `${isSelected ? "当前卷 · " : ""}余 ${formatBytes(vol.available_bytes)}`;
                const rightMetaLabel = singleVol
                  ? `总容量 ${formatBytes(vol.total_bytes)}`
                  : `${pct}% · 共 ${formatBytes(vol.total_bytes)}`;
                return `
                  <button type="button" class="volume-card ${isSelected ? "selected" : ""}" data-analyze-pick-path="${escapeHtml(vol.mount_point)}">
                    <div class="volume-top">
                      <span class="volume-name">${ICON_DRIVE}<span>${escapeHtml(vol.name)}</span></span>
                      <span class="volume-free num">${escapeHtml(rightTopLabel)}</span>
                    </div>
                    <div class="volume-bar-track"><div class="volume-bar-fill" style="width:${pct}%"></div></div>
                    <div class="volume-meta num">
                      <span>已用 ${formatBytes(vol.used_bytes)}</span>
                      <span>${escapeHtml(rightMetaLabel)}</span>
                    </div>
                  </button>`;
              })
              .join("")}
          </div>`
        : "";

    const quickPillsHtml =
      state.quickTargets.length > 0
        ? `<div class="quick-pills">
            ${state.quickTargets
              .map((qt) => {
                const active = currentPath === qt.path;
                return `<button type="button" class="chip-pill ${active ? "active" : ""}" data-analyze-pick-path="${escapeHtml(qt.path)}">${escapeHtml(qt.label)}</button>`;
              })
              .join("")}
            <button type="button" class="chip-pill" data-open-picker="analyze-path-input">选择其他目录…</button>
          </div>`
        : `<div class="quick-pills">
            <button type="button" class="chip-pill" data-open-picker="analyze-path-input">选择要分析的目录…</button>
          </div>`;

    const isScanning = Boolean(state.scanningScope);

    container.innerHTML = `
      <div class="hero-stage">
        <div class="glacier-orb">
          <div class="glacier-orb-glow"></div>
          ${buildGlacierDialSvg(activeVol ? usedPct : 64, 160, 6.5, true)}
          ${orbInner}
        </div>
        <div class="hero-copy">
          <h1 class="hero-title">${escapeHtml(headline)}</h1>
          <p class="hero-sub">${escapeHtml(subline)}</p>
        </div>
        ${volumesHtml}
        ${quickPillsHtml}
        ${
          currentPath
            ? `<div class="hero-path-readout mono" title="${escapeHtml(currentPath)}">
                 <span>当前目标：</span>
                 <span class="hero-path-text">${escapeHtml(currentPath)}</span>
               </div>`
            : ""
        }
        <div class="hero-cta-row">
          <button class="btn btn-pill-primary" type="button" data-start-analyze="1" ${isScanning ? "disabled" : ""}>开始分析</button>
        </div>
      </div>`;
  }

  function renderAnalyzeView() {
    const container = document.getElementById("analyze-content");
    const view = state.analyzeView;
    if (!container) return;
    if (!view) {
      renderAnalyzeHero();
      return;
    }

    const selectedMap = state.selected.analyze;
    const hasFooter = selectedMap.size > 0;

    const rootParent = parentDir(view.root_path);
    const rootPrefixHtml =
      rootParent && rootParent !== view.root_path
        ? `<span class="crumb-sep" style="padding:0 2px;font-size:12px;">${escapeHtml(shortenPath(rootParent))}</span><span class="crumb-sep">›</span>`
        : "";

    const crumbsHtml =
      rootPrefixHtml +
      view.breadcrumbs
        .map((c, idx) => {
          const isLast = idx === view.breadcrumbs.length - 1;
          const sep = idx > 0 ? '<span class="crumb-sep">›</span>' : "";
          return `${sep}<button type="button" class="crumb-btn ${isLast ? "current" : ""}" data-browse-node="${c.id}">${escapeHtml(c.name)}</button>`;
        })
        .join("");

    // 顶栏右侧：清晰纯数值只读容量胶囊（彻底消除"扫描卡在一半"进度条歧义）
    let volumeMeterHtml = "";
    if (view.volume_total_bytes && view.volume_total_bytes > 0) {
      const volPct = Math.min(
        100,
        Math.round(((view.volume_used_bytes || 0) / view.volume_total_bytes) * 100),
      );
      volumeMeterHtml = `
        <div class="disk-meter-inline num" title="所在磁盘卷当前容量">
          <span>已扫描 ${formatBytes(view.total_physical_bytes)}</span>
          <span class="disk-meter-sep" aria-hidden="true"></span>
          <span>所在卷已用 ${volPct}%（余 ${formatBytes(view.volume_available_bytes || 0)}）</span>
        </div>`;
    } else {
      volumeMeterHtml = `<div class="disk-meter-inline num">已扫描 ${formatBytes(view.total_physical_bytes)} · ${view.duration_ms} ms</div>`;
    }

    // 预计算与右侧树图严格一致的颜色映射（node.id -> swatch CSS var，确保深浅双主题文件夹图标清晰可读）
    const treemapItems = buildTreemapItems(view);
    const tileColorById = new Map();
    for (const item of treemapItems) {
      if (item.kind === "dir") {
        tileColorById.set(item.id, `var(--swatch-${item.colorIndex})`);
      }
    }

    const fdaStrip =
      view.access_denied_count > 0
        ? `<div class="fda-inline-strip">
            <span>有 ${view.access_denied_count} 处路径因系统权限受限已安全跳过（未计为 0 字节）。</span>
            ${
              state.os === "macos"
                ? '<button class="btn btn-xs btn-subtle" type="button" data-open-fda="1">前往授权</button>'
                : ""
            }
          </div>`
        : "";

    // 左侧圆盘仪表：在扫描根目录且有卷容量时显示“占所在卷比例”，下钻子目录后显示“占本次扫描比例”
    const isAtRoot = view.current_node_id === 0;
    let ringPct = 100;
    let ringCaption = "占扫描总计";
    if (isAtRoot && view.volume_total_bytes && view.volume_total_bytes > 0) {
      ringPct = Math.min(100, Math.round((view.current_physical_bytes / view.volume_total_bytes) * 100));
      ringCaption = "占磁盘总容量";
    } else if (view.total_physical_bytes > 0) {
      ringPct = Math.min(100, Math.round((view.current_physical_bytes / view.total_physical_bytes) * 100));
      ringCaption = "占扫描总计";
    }

    const railRowsHtml =
      view.children.length === 0
        ? '<p class="rail-summary-sub" style="padding:12px 6px;">当前目录下没有更深层子目录，可切换右侧查看大文件。</p>'
        : view.children
            .map((child) => {
              const isProtected = Boolean(child.is_protected);
              const isSelected = !isProtected && selectedMap.has(child.path);
              const checkedAttr = isSelected ? "checked" : "";
              const swatchColor = tileColorById.get(child.id) || "var(--swatch-other)";
              const leadSlotHtml = isProtected
                ? `<span class="rail-lead-slot" title="命中防误删保护规则，禁止删除">
                     <span class="rail-folder-ico" style="color:${swatchColor};">${ICON_FOLDER}</span>
                   </span>`
                : `<span class="rail-lead-slot">
                     <span class="rail-folder-ico has-check" style="color:${swatchColor};">${ICON_FOLDER}</span>
                     <span class="rail-check-overlay">
                       <input class="mint-check row-checkbox" type="checkbox" ${checkedAttr}
                         data-select-scope="analyze"
                         data-path="${escapeHtml(child.path)}"
                         data-size="${child.physical_bytes}"
                         title="勾选以移入${escapeHtml(state.trashLabel)}" />
                     </span>
                   </span>`;
              const trailingIconHtml = isProtected
                ? `<span class="rail-lock-badge" title="受保护目录，禁止删除">${ICON_LOCK}</span>`
                : "";
              return `
                <div class="rail-row ${isSelected ? "is-selected" : ""}" data-hover-id="${child.id}" data-row-browse="${child.id}">
                  ${leadSlotHtml}
                  <div class="rail-row-info">
                    <span class="rail-row-name-text" title="${escapeHtml(child.path)}">${escapeHtml(child.name)}</span>
                    <span class="rail-row-size num">${formatBytes(child.physical_bytes)} · ${child.share_percent.toFixed(1)}%</span>
                  </div>
                  <div class="rail-row-right">
                    <button class="rail-reveal-btn" type="button" data-reveal-path="${escapeHtml(child.path)}" title="在文件管理器中定位">定位</button>
                    ${trailingIconHtml}
                    ${ICON_CHEVRON}
                  </div>
                </div>`;
            })
            .join("");

    const rightStageHtml =
      state.analyzeSubView === "topfiles"
        ? renderTopFilesPaneHtml(view, selectedMap)
        : '<div class="treemap-stage" id="analyze-treemap-stage"></div>';

    const dedupNote =
      view.hardlink_dedup_count > 0
        ? `硬链接去重 ${view.hardlink_dedup_count.toLocaleString()}`
        : `耗时 ${view.duration_ms} ms`;

    container.innerHTML = `
      <div class="analyze-workspace ${hasFooter ? "has-footer" : ""}">
        <div class="analyze-topbar">
          <div class="breadcrumbs">${crumbsHtml}</div>
          <div class="analyze-topbar-right">
            ${volumeMeterHtml}
            <div class="seg-switch" role="tablist" aria-label="视图切换">
              <button class="seg-switch-btn ${state.analyzeSubView === "treemap" ? "active" : ""}" type="button" data-analyze-subview="treemap">空间树图</button>
              <button class="seg-switch-btn ${state.analyzeSubView === "topfiles" ? "active" : ""}" type="button" data-analyze-subview="topfiles">Top 大文件</button>
            </div>
            <button class="btn btn-xs btn-subtle" type="button" data-analyze-reset="1">切换目录</button>
            <button class="icon-circle-btn" type="button" data-start-analyze="1" title="重新扫描当前目录" aria-label="重新扫描">
              ${ICON_REFRESH}
            </button>
          </div>
        </div>

        ${fdaStrip}

        <div class="analyze-split">
          <aside class="analyze-rail" aria-label="当前目录结构">
            <div class="rail-summary">
              <div class="rail-ring-wrap">
                ${buildGlacierDialSvg(ringPct, 74, 4, false)}
                <div class="rail-ring-center num">${ringPct}%</div>
              </div>
              <div class="rail-summary-primary num">${formatBytes(view.current_physical_bytes)} · ${escapeHtml(ringCaption)}</div>
              <div class="rail-summary-sub num">${view.current_file_count.toLocaleString()} 个文件 · ${escapeHtml(dedupNote)}</div>
            </div>
            <div class="rail-heading">
              <span>当前目录</span>
              <span class="num">按物理占用</span>
            </div>
            <div class="rail-list" id="analyze-rail-list">${railRowsHtml}</div>
            <div class="rail-foot-hint">
              <span>点击下钻</span>
              <span>悬停勾选进${escapeHtml(state.trashLabel)}</span>
            </div>
          </aside>

          ${rightStageHtml}
        </div>
      </div>`;

    if (state.analyzeSubView === "treemap") {
      attachTreemapObserver();
      layoutTreemapInStage();
    } else {
      detachTreemapObserver();
    }
  }

  function renderTopFilesPaneHtml(view, selectedMap) {
    if (!view.top_files || view.top_files.length === 0) {
      return `
        <div class="topfiles-pane">
          <div class="hero-stage" style="padding:40px 24px;">
            <p class="hero-sub">当前目录未发现可计入物理占用的文件。</p>
          </div>
        </div>`;
    }
    const rows = view.top_files
      .slice(0, 60)
      .map((file) => {
        const checked = selectedMap.has(file.path) ? "checked" : "";
        return `
          <div class="topfile-row">
            <input class="mint-check row-checkbox" type="checkbox" ${checked}
              data-select-scope="analyze"
              data-path="${escapeHtml(file.path)}"
              data-size="${file.physical_bytes}" />
            <div class="topfile-main">
              <span class="topfile-name" title="${escapeHtml(file.path)}">${escapeHtml(baseName(file.path))}</span>
              <span class="topfile-path mono" title="${escapeHtml(file.path)}">${escapeHtml(shortenPath(parentDir(file.path)))}</span>
            </div>
            <div class="row-hover-actions">
              <button class="row-micro-btn" type="button" data-reveal-path="${escapeHtml(file.path)}">定位</button>
              <button class="row-micro-btn" type="button" data-whitelist-path="${escapeHtml(file.path)}">白名单</button>
            </div>
            <span class="check-row-size num">${formatBytes(file.physical_bytes)}</span>
          </div>`;
      })
      .join("");
    return `<div class="topfiles-pane">${rows}</div>`;
  }

  // =========================================================================
  // Squarified Treemap 算法（Bruls-Huizing-van Wijk，自适应高宽比不拉条）
  // =========================================================================
  function detachTreemapObserver() {
    if (state.treemapObserver) {
      state.treemapObserver.disconnect();
      state.treemapObserver = null;
    }
  }

  function attachTreemapObserver() {
    detachTreemapObserver();
    const stage = document.getElementById("analyze-treemap-stage");
    if (!stage || typeof ResizeObserver === "undefined") return;
    state.treemapObserver = new ResizeObserver(() => {
      layoutTreemapInStage();
    });
    state.treemapObserver.observe(stage);
  }

  function buildTreemapItems(view) {
    const rawChildren = (view.children || []).filter((c) => c.physical_bytes > 0);
    if (rawChildren.length === 0) return [];

    const totalBytes = rawChildren.reduce((s, c) => s + c.physical_bytes, 0);
    const directBytes = Math.max(0, (view.current_physical_bytes || 0) - totalBytes);

    const primary = [];
    const remainder = [];

    for (let i = 0; i < rawChildren.length; i += 1) {
      const c = rawChildren[i];
      const share = totalBytes > 0 ? c.physical_bytes / totalBytes : 0;
      if (primary.length < 10 && (share >= 0.022 || primary.length < 2)) {
        primary.push({
          kind: "dir",
          id: c.id,
          name: c.name,
          path: c.path,
          bytes: c.physical_bytes,
          share: c.share_percent,
          isProtected: Boolean(c.is_protected),
          colorIndex: i % 8,
        });
      } else {
        remainder.push(c);
      }
    }

    if (remainder.length > 0) {
      const remBytes = remainder.reduce((s, c) => s + c.physical_bytes, 0);
      const remShare =
        view.current_physical_bytes > 0 ? (remBytes / view.current_physical_bytes) * 100 : 0;
      primary.push({
        kind: "other",
        id: -1,
        name: `其余 ${remainder.length} 项`,
        path: "",
        bytes: remBytes,
        share: remShare,
        isProtected: false,
        colorIndex: -1,
      });
    }

    if (directBytes > 0 && directBytes / Math.max(1, view.current_physical_bytes) >= 0.025) {
      primary.push({
        kind: "files",
        id: -2,
        name: "当前层散落文件",
        path: "",
        bytes: directBytes,
        share: (directBytes / Math.max(1, view.current_physical_bytes)) * 100,
        isProtected: false,
        colorIndex: 7,
      });
    }

    // 防止极度倾斜目录（如某项占 99.9%）把次要合并块压成不可见的 0 像素缝
    const sumW = primary.reduce((s, it) => s + it.bytes, 0);
    const floorW = sumW * 0.025;
    return primary
      .map((it) => ({
        ...it,
        layoutWeight: it.bytes > 0 ? Math.max(it.bytes, floorW) : 0,
      }))
      .sort((a, b) => b.layoutWeight - a.layoutWeight);
  }

  function squarifyLayout(items, x, y, w, h) {
    const rects = [];
    if (!items.length || w <= 2 || h <= 2) return rects;

    const totalWeight = items.reduce((s, it) => s + it.layoutWeight, 0);
    if (totalWeight <= 0) return rects;

    const totalArea = w * h;
    const scaled = items.map((it) => ({
      item: it,
      area: (it.layoutWeight / totalWeight) * totalArea,
    }));

    let rx = x;
    let ry = y;
    let rw = w;
    let rh = h;
    let idx = 0;

    function worstAspect(row, shortSide) {
      if (!row.length || shortSide <= 0) return Infinity;
      let sum = 0;
      let maxA = 0;
      let minA = Infinity;
      for (const r of row) {
        sum += r.area;
        if (r.area > maxA) maxA = r.area;
        if (r.area < minA) minA = r.area;
      }
      if (minA <= 0) return Infinity;
      const s2 = shortSide * shortSide;
      const sum2 = sum * sum;
      return Math.max((s2 * maxA) / sum2, sum2 / (s2 * minA));
    }

    while (idx < scaled.length) {
      const horizontalStrip = rw >= rh;
      const shortSide = horizontalStrip ? rh : rw;
      const row = [scaled[idx]];
      let curWorst = worstAspect(row, shortSide);
      idx += 1;

      while (idx < scaled.length) {
        const nextRow = row.concat(scaled[idx]);
        const nextWorst = worstAspect(nextRow, shortSide);
        if (nextWorst <= curWorst) {
          row.push(scaled[idx]);
          curWorst = nextWorst;
          idx += 1;
        } else {
          break;
        }
      }

      const rowArea = row.reduce((s, r) => s + r.area, 0);
      if (horizontalStrip) {
        const stripW = rh > 0 ? rowArea / rh : 0;
        let curY = ry;
        for (const r of row) {
          const itemH = stripW > 0 ? r.area / stripW : 0;
          rects.push({ item: r.item, x: rx, y: curY, w: stripW, h: itemH });
          curY += itemH;
        }
        rx += stripW;
        rw = Math.max(0, rw - stripW);
      } else {
        const stripH = rw > 0 ? rowArea / rw : 0;
        let curX = rx;
        for (const r of row) {
          const itemW = stripH > 0 ? r.area / stripH : 0;
          rects.push({ item: r.item, x: curX, y: ry, w: itemW, h: stripH });
          curX += itemW;
        }
        ry += stripH;
        rh = Math.max(0, rh - stripH);
      }
    }

    return rects;
  }

  function layoutTreemapInStage() {
    const stage = document.getElementById("analyze-treemap-stage");
    const view = state.analyzeView;
    if (!stage || !view) return;

    const width = stage.clientWidth;
    const height = stage.clientHeight;
    if (width < 40 || height < 40) return;

    const items = buildTreemapItems(view);
    if (items.length === 0) {
      stage.innerHTML = `
        <div class="hero-stage" style="height:100%;padding:24px;">
          <p class="hero-sub">当前目录没有更深层子目录，可点击上方「Top 大文件」查看当前目录内的单文件排行。</p>
        </div>`;
      return;
    }

    const gap = 5;
    const rects = squarifyLayout(items, 0, 0, width, height);
    const selectedMap = state.selected.analyze;

    stage.innerHTML = rects
      .map(({ item, x, y, w, h }) => {
        const tx = Math.round(x + gap / 2);
        const ty = Math.round(y + gap / 2);
        const tw = Math.max(24, Math.round(w - gap));
        const th = Math.max(24, Math.round(h - gap));
        const isLarge = tw >= 148 && th >= 110;
        const isCompact = tw < 126 || th < 72;
        const isNarrow = tw < 96;
        const isTiny = tw < 72 || th < 46;
        const bgVar = item.kind === "other" ? "var(--tile-other)" : `var(--tile-${item.colorIndex})`;
        const isSelected = item.kind === "dir" && !item.isProtected && selectedMap.has(item.path);
        const iconSvg = item.kind === "other" ? ICON_GRID : ICON_FOLDER;
        const sizeLabel = isLarge
          ? `${formatBytes(item.bytes)} · ${item.share.toFixed(1)}%`
          : formatBytes(item.bytes);
        const browseAttr =
          item.kind === "dir"
            ? `data-tile-browse="${item.id}" data-hover-id="${item.id}"`
            : item.kind === "files"
              ? 'data-analyze-subview="topfiles"'
              : "";

        const checkHtml =
          item.kind === "dir" && !item.isProtected
            ? `<input class="mint-check row-checkbox treemap-tile-check" type="checkbox" ${isSelected ? "checked" : ""}
                 data-select-scope="analyze"
                 data-path="${escapeHtml(item.path)}"
                 data-size="${item.bytes}"
                 title="勾选以移入${escapeHtml(state.trashLabel)}" />`
            : "";

        const lockHtml =
          item.kind === "dir" && item.isProtected
            ? `<span class="treemap-tile-lock" title="命中防误删保护规则">${ICON_LOCK}</span>`
            : "";

        return `
          <div class="treemap-tile ${isLarge ? "large" : ""} ${isCompact ? "compact" : ""} ${isNarrow ? "narrow" : ""} ${isTiny ? "tiny" : ""} ${item.kind === "other" ? "is-other" : ""} ${isSelected ? "is-selected" : ""}"
            ${browseAttr}
            title="${escapeHtml(item.name)} · ${formatBytes(item.bytes)} (${item.share.toFixed(1)}%)"
            style="left:${tx}px;top:${ty}px;width:${tw}px;height:${th}px;background-color:${bgVar};">
            ${checkHtml}
            ${lockHtml}
            <div class="treemap-tile-name">${iconSvg}<span>${escapeHtml(item.name)}</span></div>
            <div class="treemap-tile-size num">${escapeHtml(sizeLabel)}</div>
          </div>`;
      })
      .join("");
  }

  // =========================================================================
  // 2 & 3. 智能清理 & 项目清理（居中舞台 + 分组清透核对清单）
  // =========================================================================
  function presentCandidate(item, scope) {
    const shortPath = shortenPath(item.path);
    if (scope === "purge") {
      const artifactDir = baseName(item.path);
      const projDir = baseName(parentDir(item.path));
      const title = projDir ? `${projDir} / ${artifactDir}` : artifactDir;
      const parts = String(item.reason || "").split("·");
      const rawKind = (parts[0] || "构建产物").trim();
      const shortTag =
        rawKind
          .replace(/（.*?）/g, "")
          .replace(/构建产物|构建缓存|依赖目录/g, "")
          .trim() || "构建产物";
      let note = parts.slice(1).join("·").trim();
      // 精简与组头重复的措辞，并把机械的“0 天前有改动”改为自然中文
      note = note
        .replace(/（0 天前有改动[^）]*）/g, "（今日有改动）")
        .replace(/，默认不勾选/g, "")
        .replace(/，可安全重建/g, "")
        .trim();
      return {
        title,
        tag: shortTag,
        subtitle: note ? `${shortPath} · ${note}` : shortPath,
      };
    }

    // 智能清理：旧安装包 vs 安全缓存（分组头已写明默认不勾选，此处只保留关键龄期）
    if (item.module === "installer") {
      const fileName = baseName(item.path);
      const ageMatch = String(item.reason || "").match(/存放已\s*\d+\s*天/);
      const ageText = ageMatch ? ageMatch[0] : "历史安装包";
      return {
        title: fileName,
        tag: "安装包",
        subtitle: `${shortenPath(parentDir(item.path))} · ${ageText}`,
      };
    }

    const cleanLabel = String(item.reason || baseName(item.path)).replace(/（[^）]*）/g, "").trim();
    return {
      title: cleanLabel || baseName(item.path),
      tag: item.risk === "safe" ? "" : "临时文件",
      subtitle: shortPath,
    };
  }

  function renderCleanHero() {
    const container = document.getElementById("clean-content");
    if (!container) return;

    const opts = state.cleanOpts;
    const isScanning = Boolean(state.scanningScope);

    container.innerHTML = `
      <div class="hero-stage">
        <div class="hero-capy-emblem">
          <div class="hero-capy-aura"></div>
          ${HERO_CAPY_SVG}
        </div>
        <div class="hero-copy">
          <h1 class="hero-title">安全清理缓存与旧安装包</h1>
          <p class="hero-sub">只读预演、逐项核对，绝不触碰密码与个人文档；确认后移入系统${escapeHtml(state.trashLabel)}。</p>
        </div>
        <div class="scope-cards-grid">
          <button type="button" class="scope-card ${opts.includeCaches ? "active" : ""}" data-toggle-clean-opt="includeCaches">
            <div class="scope-card-head">
              <span class="scope-card-title">安全应用缓存</span>
              <span class="scope-status-mark" aria-hidden="true">✓</span>
            </div>
            <span class="scope-card-desc">浏览器网页缓存、npm / pip / Homebrew 等包管理器下载缓存，删除后自动重建。</span>
            <div class="scope-card-foot">
              <span>覆盖类型</span>
              <span>浏览器 · 包管理器缓存</span>
            </div>
          </button>

          <div class="scope-card ${opts.includeInstallers ? "active" : ""}" role="button" tabindex="0" data-toggle-clean-opt="includeInstallers">
            <div class="scope-card-head">
              <span class="scope-card-title">下载与桌面旧安装包</span>
              <span class="scope-status-mark" aria-hidden="true">✓</span>
            </div>
            <span class="scope-card-desc">发现长期滞留的 .dmg / .pkg / .exe / .msi 安装程序，默认不勾选待你核对。</span>
            <div class="scope-card-foot" data-stop-card-toggle="1">
              <span>存放阈值</span>
              <label style="display:inline-flex;align-items:center;gap:6px;">
                <span>超过</span>
                <input id="clean-days-inline" class="chip-num-inline mono" type="number" min="0" max="3650" value="${opts.installerDays}" />
                <span>天</span>
              </label>
            </div>
          </div>
        </div>
        <div class="hero-cta-row">
          <button class="btn btn-pill-primary" type="button" data-start-clean="1" ${isScanning ? "disabled" : ""}>扫描可清理项</button>
        </div>
      </div>`;
  }

  function getPurgeTargetPath() {
    const input = document.getElementById("purge-path-input");
    return (input && input.value.trim()) || "";
  }

  function setPurgeTargetPath(path) {
    const input = document.getElementById("purge-path-input");
    if (input) input.value = path;
  }

  function renderPurgeHero() {
    const container = document.getElementById("purge-content");
    if (!container) return;

    const opts = state.purgeOpts;
    const currentPath = getPurgeTargetPath();
    const isScanning = Boolean(state.scanningScope);

    const xcodePill =
      state.os === "macos"
        ? `<button type="button" class="chip-pill ${opts.includeXcode ? "active" : ""}" data-toggle-purge-opt="includeXcode">
             ${opts.includeXcode ? "✓ " : ""}一并扫描 Xcode DerivedData
           </button>`
        : "";

    container.innerHTML = `
      <div class="hero-stage">
        <div class="hero-capy-emblem">
          <div class="hero-capy-aura"></div>
          ${HERO_CAPY_SVG}
        </div>
        <div class="hero-copy">
          <h1 class="hero-title">精准瘦身开发构建产物</h1>
          <p class="hero-sub">严格核验同级项目标志文件，命中即剪枝且自动保护近期活跃仓库。</p>
        </div>
        <div class="scope-cards-grid">
          <button type="button" class="scope-card active" data-open-picker="purge-path-input">
            <div class="scope-card-head">
              <span class="scope-card-title">代码仓库根目录</span>
              <span class="tag-subtle">点击更换</span>
            </div>
            <span class="scope-card-desc mono" title="${escapeHtml(currentPath)}">${escapeHtml(currentPath || "点击选择代码目录")}</span>
            <div class="scope-card-foot">
              <span>支持特征</span>
              <span>Rust · Node · Python · Gradle</span>
            </div>
          </button>

          <div class="scope-card active" style="cursor:default;">
            <div class="scope-card-head">
              <span class="scope-card-title">活跃项目防误删保护</span>
              <span class="scope-status-mark" aria-hidden="true">✓</span>
            </div>
            <span class="scope-card-desc">保护期内修改过源码的仓库默认不勾选，避免误清正在编译的依赖缓存。</span>
            <div class="scope-card-foot">
              <span>活跃保护期</span>
              <label style="display:inline-flex;align-items:center;gap:6px;">
                <input id="purge-days-inline" class="chip-num-inline mono" type="number" min="0" max="365" value="${opts.activeDays}" />
                <span>天内不自动勾选</span>
              </label>
            </div>
          </div>
        </div>
        ${xcodePill ? `<div class="quick-pills">${xcodePill}</div>` : ""}
        <div class="hero-cta-row">
          <button class="btn btn-pill-primary" type="button" data-start-purge="1" ${isScanning ? "disabled" : ""}>扫描构建产物</button>
        </div>
      </div>`;
  }

  function renderCandidateGroups(scope, report) {
    const container = document.getElementById(`${scope}-content`);
    if (!container) return;
    if (!report) {
      if (scope === "clean") renderCleanHero();
      else renderPurgeHero();
      return;
    }

    const selectedMap = state.selected[scope];
    if (report.candidates.length === 0) {
      const emptyTitle =
        scope === "clean" ? "没有发现多余的缓存或旧安装包" : "没有发现可清理的构建产物";
      const emptySub =
        report.protected_skipped.length > 0
          ? `你的空间目前很清爽（已按白名单与防误删规则保护跳过 ${report.protected_skipped.length} 项）。`
          : "当前扫描范围内未发现符合安全规则的冗余文件。";
      container.innerHTML = `
        <div class="hero-stage">
          <div class="glacier-orb">
            <div class="glacier-orb-glow"></div>
            ${buildGlacierDialSvg(100, 152, 4)}
            <div class="glacier-orb-center">
              <span class="glacier-orb-pct" style="font-size:20px;">已清爽</span>
              <span class="glacier-orb-caption">耗时 ${report.duration_ms} ms</span>
            </div>
          </div>
          <div class="hero-copy">
            <h1 class="hero-title">${escapeHtml(emptyTitle)}</h1>
            <p class="hero-sub">${escapeHtml(emptySub)}</p>
          </div>
          <div class="hero-cta-row">
            <button class="btn btn-subtle" type="button" data-reset-scope="${scope}">返回调整条件</button>
            <button class="btn btn-pill-primary btn-sm-pill" type="button" data-rescan-scope="${scope}">重新扫描</button>
          </div>
        </div>`;
      return;
    }

    const totalBytes = report.candidates.reduce((s, c) => s + (Number(c.size_bytes) || 0), 0);
    const bySizeDesc = (a, b) => (Number(b.size_bytes) || 0) - (Number(a.size_bytes) || 0);
    const safeItems = report.candidates.filter((c) => c.risk === "safe").slice().sort(bySizeDesc);
    const reviewItems = report.candidates.filter((c) => c.risk !== "safe").slice().sort(bySizeDesc);

    const groups = [];
    if (scope === "clean") {
      if (safeItems.length > 0) {
        groups.push({
          title: "安全可重建缓存",
          tone: "safe",
          note: "删除后应用自动重建，不含密码、书签与登录状态",
          items: safeItems,
        });
      }
      if (reviewItems.length > 0) {
        groups.push({
          title: "需人工核对（旧安装包与临时项）",
          tone: "warn",
          note: `默认不勾选，请逐项核对后移入${state.trashLabel}`,
          items: reviewItems,
        });
      }
    } else {
      if (safeItems.length > 0) {
        groups.push({
          title: "静默项目构建产物",
          tone: "safe",
          note: `超过 ${state.purgeOpts.activeDays} 天未改动，可随时重新编译或安装依赖`,
          items: safeItems,
        });
      }
      if (reviewItems.length > 0) {
        groups.push({
          title: "近期活跃项目（默认保护）",
          tone: "warn",
          note: "近期修改过源码，默认不勾选，确认后再清理",
          items: reviewItems,
        });
      }
    }

    const groupsHtml = groups
      .map((grp) => {
        const grpBytes = grp.items.reduce((s, c) => s + (Number(c.size_bytes) || 0), 0);
        const rowsHtml = grp.items
          .map((item) => {
            const viewItem = presentCandidate(item, scope);
            const checked = selectedMap.has(item.path) ? "checked" : "";
            const tagHtml = viewItem.tag
              ? `<span class="tag-subtle">${escapeHtml(viewItem.tag)}</span>`
              : "";
            return `
              <div class="check-row">
                <input class="mint-check row-checkbox" type="checkbox" ${checked}
                  data-select-scope="${scope}"
                  data-path="${escapeHtml(item.path)}"
                  data-size="${item.size_bytes}" />
                <div class="check-row-body">
                  <div class="check-row-top">
                    <span class="check-row-title" title="${escapeHtml(item.path)}">${escapeHtml(viewItem.title)}</span>
                    ${tagHtml}
                  </div>
                  <span class="check-row-path mono" title="${escapeHtml(item.path)}">${escapeHtml(viewItem.subtitle)}</span>
                </div>
                <div class="row-hover-actions">
                  <button class="row-micro-btn" type="button" data-reveal-path="${escapeHtml(item.path)}">定位</button>
                  <button class="row-micro-btn" type="button" data-whitelist-path="${escapeHtml(item.path)}">白名单</button>
                </div>
                <span class="check-row-size num">${formatBytes(item.size_bytes)}</span>
              </div>`;
          })
          .join("");

        return `
          <section class="group-section">
            <div class="group-head">
              <div class="group-head-left">
                <span class="group-accent-bar ${grp.tone === "warn" ? "warn" : ""}" aria-hidden="true"></span>
                <h2 class="group-title">${escapeHtml(grp.title)}</h2>
                <span class="group-meta num">${formatBytes(grpBytes)} · ${grp.items.length} 项</span>
              </div>
              <span class="group-note">${escapeHtml(grp.note)}</span>
            </div>
            <div class="group-card">${rowsHtml}</div>
          </section>`;
      })
      .join("");

    const headingTitle =
      scope === "clean" ? `发现 ${formatBytes(totalBytes)} 可释放空间` : `发现 ${formatBytes(totalBytes)} 构建产物`;
    const protectedText =
      report.protected_skipped.length > 0
        ? ` · 已保护跳过 ${report.protected_skipped.length} 项`
        : "";
    const presetMode = detectSelectionPreset(scope, report.candidates);

    container.innerHTML = `
      <div class="review-header">
        <div class="review-title-block">
          <h1 class="review-title num">${escapeHtml(headingTitle)}</h1>
          <p class="review-sub num">共 ${report.candidates.length} 个候选项 · 耗时 ${report.duration_ms} ms${escapeHtml(protectedText)}</p>
        </div>
        <div class="review-actions">
          <div class="seg-switch" data-preset-group="${scope}">
            <button class="seg-switch-btn ${presetMode === "safe" ? "active" : ""}" type="button" data-select-safe="${scope}">仅选安全项</button>
            <button class="seg-switch-btn ${presetMode === "all" ? "active" : ""}" type="button" data-select-all="${scope}">全选</button>
            <button class="seg-switch-btn ${presetMode === "none" ? "active" : ""}" type="button" data-select-none="${scope}">全不选</button>
          </div>
          <button class="btn btn-xs btn-subtle" type="button" data-reset-scope="${scope}">调整条件</button>
          <button class="icon-circle-btn" type="button" data-rescan-scope="${scope}" title="重新扫描" aria-label="重新扫描">
            ${ICON_REFRESH}
          </button>
        </div>
      </div>
      <div class="panel-scroll">${groupsHtml}</div>`;
  }

  function detectSelectionPreset(scope, candidates) {
    const map = state.selected[scope];
    if (!map || !candidates || candidates.length === 0) return "";
    if (map.size === 0) return "none";
    if (map.size === candidates.length) return "all";
    const defaultPaths = candidates.filter((c) => c.default_selected).map((c) => c.path);
    if (defaultPaths.length > 0 && map.size === defaultPaths.length && defaultPaths.every((p) => map.has(p))) {
      return "safe";
    }
    return "";
  }

  function syncSelectionPresetButtons(scope) {
    const group = document.querySelector(`[data-preset-group="${scope}"]`);
    if (!group) return;
    const report = scope === "purge" ? state.purgeReport : state.cleanReport;
    if (!report) return;
    const mode = detectSelectionPreset(scope, report.candidates);
    const safeBtn = group.querySelector("[data-select-safe]");
    const allBtn = group.querySelector("[data-select-all]");
    const noneBtn = group.querySelector("[data-select-none]");
    if (safeBtn) safeBtn.classList.toggle("active", mode === "safe");
    if (allBtn) allBtn.classList.toggle("active", mode === "all");
    if (noneBtn) noneBtn.classList.toggle("active", mode === "none");
  }

  // =========================================================================
  // 4. 软件卸载（已安装应用清单 + 展开核对关联残留）
  // =========================================================================
  function appAvatarMeta(name) {
    const clean = String(name || "A").trim();
    const first = clean.charAt(0).toUpperCase() || "A";
    let hash = 0;
    for (let i = 0; i < clean.length; i += 1) {
      hash = (hash * 31 + clean.charCodeAt(i)) >>> 0;
    }
    return {
      initial: first,
      colorVar: `var(--tile-${hash % 8})`,
    };
  }

  function confidenceLabelZh(conf) {
    if (conf === "exact") return "精确匹配";
    if (conf === "high") return "高置信";
    return "中置信·请核对";
  }

  function triggerListApps() {
    state.errors.uninstall = null;
    state.notices.uninstall = null;
    state.scanningScope = "uninstall";
    renderBanners("uninstall");
    renderScanControls("uninstall");
    postCommand({ type: "list_apps" });
  }

  function renderUninstallPanel() {
    const container = document.getElementById("uninstall-content");
    const subEl = document.getElementById("uninstall-meta-sub");
    if (!container) return;

    document.querySelectorAll("[data-uninstall-sort]").forEach((btn) => {
      btn.classList.toggle("active", btn.dataset.uninstallSort === state.uninstallSort);
    });

    if (!state.appsReport) {
      container.innerHTML = `
        <div class="hero-stage" style="padding:48px 24px;">
          <div class="hero-capy-emblem">
            <div class="hero-capy-aura"></div>
            ${HERO_CAPY_SVG}
          </div>
          <div class="hero-copy">
            <h2 class="hero-title" style="font-size:21px;">准备扫描已安装应用</h2>
            <p class="hero-sub">只读枚举第三方应用与关联残留，未勾选残留绝不删除，确认后移入系统${escapeHtml(state.trashLabel)}。</p>
          </div>
          <div class="hero-cta-row">
            <button class="btn btn-pill-primary btn-sm-pill" type="button" data-refresh-apps="1">扫描已安装应用</button>
          </div>
        </div>`;
      return;
    }

    const searchInput = document.getElementById("uninstall-search-input");
    const query = (searchInput ? searchInput.value : "").trim().toLowerCase();
    const allApps = state.appsReport.apps || [];

    const filtered = allApps.filter((app) => {
      if (!query) return true;
      return (
        String(app.name || "").toLowerCase().includes(query) ||
        String(app.publisher || "").toLowerCase().includes(query) ||
        String(app.bundle_id || "").toLowerCase().includes(query)
      );
    });

    const sorted = filtered.slice().sort((a, b) => {
      if (state.uninstallSort === "name") {
        return String(a.name || "").localeCompare(String(b.name || ""), "zh-CN");
      }
      return (Number(b.size_bytes) || 0) - (Number(a.size_bytes) || 0);
    });

    if (subEl) {
      const filterNote = query ? `（筛选出 ${sorted.length} 个）` : "";
      subEl.textContent = `共 ${allApps.length} 个应用${filterNote} · 合计主程序 ${formatBytes(state.appsReport.total_size_bytes)} · 展开逐项核对关联残留`;
    }

    if (sorted.length === 0) {
      container.innerHTML = `
        <div class="hero-stage" style="padding:48px 24px;">
          <div class="hero-copy">
            <h2 class="hero-title" style="font-size:19px;">${query ? "没有匹配该关键词的应用" : "未检测到可管理的第三方应用"}</h2>
            <p class="hero-sub">${query ? "请更换关键词或清空搜索框查看全部应用。" : "系统核心内置组件已自动受保护隐藏，点击右上角可重新扫描。"}</p>
          </div>
        </div>`;
      return;
    }

    const selectedMap = state.selected.uninstall;
    const rowsHtml = sorted
      .map((app) => {
        const isExpanded = state.expandedAppIds.has(app.id);
        const avatar = appAvatarMeta(app.name);
        const versionTag = app.version ? `<span class="tag-subtle">v${escapeHtml(app.version)}</span>` : "";
        const subParts = [];
        if (app.publisher) subParts.push(app.publisher);
        if (app.bundle_id) subParts.push(app.bundle_id);
        else if (app.install_path) subParts.push(shortenPath(app.install_path));
        subParts.push(app.is_user_scope ? "用户级安装" : "系统级安装");
        const sizeLabel = app.size_bytes > 0 ? formatBytes(app.size_bytes) : "展开查看";

        let drawerHtml = "";
        if (isExpanded) {
          drawerHtml = renderResidualDrawerHtml(app, selectedMap);
        }

        const iconImgHtml = app.icon_url
          ? `<img class="app-icon-img" src="${escapeHtml(app.icon_url)}" width="36" height="36" alt="" loading="lazy" />`
          : "";

        return `
          <div class="app-list-item ${isExpanded ? "expanded" : ""}">
            <div class="app-summary-row" data-toggle-app-id="${escapeHtml(app.id)}">
              <div class="app-icon-wrap">
                <span class="app-avatar-fallback" style="background-color:${avatar.colorVar};">${escapeHtml(avatar.initial)}</span>
                ${iconImgHtml}
              </div>
              <div class="app-meta-col">
                <div class="app-name-line">
                  <span class="app-name" title="${escapeHtml(app.name)}">${escapeHtml(app.name)}</span>
                  ${versionTag}
                </div>
                <span class="app-sub mono" title="${escapeHtml(subParts.join(" · "))}">${escapeHtml(subParts.join(" · "))}</span>
              </div>
              <span class="app-size-col num">${escapeHtml(sizeLabel)}</span>
              <span class="app-expand-chevron">
                <span>${isExpanded ? "收起" : "核对残留"}</span>
                ${ICON_CHEVRON}
              </span>
            </div>
            ${drawerHtml}
          </div>`;
      })
      .join("");

    container.innerHTML = `<div class="group-card">${rowsHtml}</div>`;
    syncLoadedNativeIcons(container);
  }

  function renderResidualDrawerHtml(app, selectedMap) {
    if (state.loadingAppIds.has(app.id)) {
      return `
        <div class="residual-drawer">
          <div class="residual-loading">正在只读检索「${escapeHtml(app.name)}」的关联支持数据、缓存、偏好设置与启动项…</div>
        </div>`;
    }

    const inspect = state.appInspects.get(app.id);
    if (!inspect) {
      return `
        <div class="residual-drawer">
          <div class="residual-loading">等待加载残留清单…</div>
        </div>`;
    }

    const nativeBtnHtml = app.has_native_uninstaller
      ? `<button class="btn btn-accent-soft" type="button" data-launch-native-uninstall="${escapeHtml(app.id)}">启动官方卸载程序</button>`
      : "";

    const quickBtnsHtml =
      inspect.items.length > 0
        ? `<div class="seg-switch">
            ${
              app.can_trash_main_app
                ? `<button class="seg-switch-btn" type="button" data-app-select-main="${escapeHtml(app.id)}">仅选主程序</button>`
                : ""
            }
            <button class="seg-switch-btn" type="button" data-app-select-all="${escapeHtml(app.id)}">本应用全选</button>
            <button class="seg-switch-btn" type="button" data-app-select-none="${escapeHtml(app.id)}">取消勾选</button>
          </div>`
        : "";

    const drawerNote = app.has_native_uninstaller
      ? "Windows 建议先点击「启动官方卸载程序」移除注册表与服务，再勾选下方关联残留移入回收站。"
      : `仅主程序可快捷勾选，全部关联残留默认不勾选，请逐条确认后再移入${state.trashLabel}。`;

    let tableHtml = "";
    let appSelectedCount = 0;
    let appSelectedBytes = 0;
    for (const it of inspect.items) {
      if (selectedMap.has(it.path)) {
        appSelectedCount += 1;
        appSelectedBytes += Number(it.size_bytes) || 0;
      }
    }

    if (inspect.items.length === 0) {
      tableHtml = `<div class="residual-loading">未在用户配置与缓存目录中发现关联残留项${
        app.has_native_uninstaller ? "；如需卸载软件请点击上方「启动官方卸载程序」。" : "。"
      }</div>`;
    } else {
      const rows = inspect.items
        .map((item) => {
          const checked = selectedMap.has(item.path) ? "checked" : "";
          let riskBadge = '<span class="residual-meta-caution">含配置/数据 · 请核对</span>';
          let impactText = "可能包含本地账号、配置或历史记录，请逐项核对";
          if (item.kind === "application") {
            riskBadge = '<span class="residual-meta-plain">主程序本体</span>';
            impactText = `应用本体，移入${state.trashLabel}后随时可放回原处`;
          } else if (item.kind === "cache" || item.kind === "logs" || item.kind === "saved_state") {
            riskBadge = '<span class="residual-meta-plain">可自动重建</span>';
            impactText = "临时缓存或运行日志，删除后应用可自动重建";
          }
          return `
            <div class="residual-row">
              <input class="mint-check row-checkbox" type="checkbox" ${checked}
                data-select-scope="uninstall"
                data-path="${escapeHtml(item.path)}"
                data-size="${item.size_bytes}" />
              <div class="residual-kind-cell">
                <span class="residual-kind-label">${escapeHtml(item.kind_label)}</span>
                ${riskBadge}
              </div>
              <div class="residual-path-cell">
                <span class="residual-path-text mono" title="${escapeHtml(item.path)}">${escapeHtml(shortenPath(item.path))}</span>
                <span class="residual-reason-text">${escapeHtml(impactText)}</span>
              </div>
              <div class="row-hover-actions">
                <button class="row-micro-btn" type="button" data-reveal-path="${escapeHtml(item.path)}">定位</button>
                <button class="row-micro-btn" type="button" data-whitelist-path="${escapeHtml(item.path)}">白名单</button>
              </div>
              <span class="check-row-size num">${formatBytes(item.size_bytes)}</span>
            </div>`;
        })
        .join("");
      tableHtml = `<div class="residual-table">${rows}</div>`;
    }

    const skippedHtml =
      inspect.protected_skipped && inspect.protected_skipped.length > 0
        ? `<div class="residual-protected-note">安全拦截：已按防误删黑名单或白名单自动跳过 ${inspect.protected_skipped.length} 处受保护路径。</div>`
        : "";

    const residualCount = inspect.items.filter((it) => it.kind !== "application").length;
    const summaryTitle = `共发现 ${inspect.items.length} 项（含 ${residualCount} 项关联残留 · ${formatBytes(inspect.residual_bytes)}）`;

    const drawerFootHtml =
      inspect.items.length > 0
        ? `<div class="residual-drawer-foot">
             <span class="residual-foot-status num">${
               appSelectedCount > 0
                 ? `本应用已选 ${appSelectedCount} 项 · 预计释放 ${formatBytes(appSelectedBytes)}`
                 : `勾选要清理的主程序或残留后，点击右侧按钮移入系统${state.trashLabel}`
             }</span>
             <button class="btn ${appSelectedCount > 0 ? "btn-pill-primary btn-xs-pill" : "btn-subtle btn-xs"}"
               type="button"
               data-open-uninstall-confirm="1"
               ${appSelectedCount === 0 ? "disabled" : ""}>${
                 appSelectedCount > 0
                   ? `移入${escapeHtml(state.trashLabel)} · ${formatBytes(appSelectedBytes)}`
                   : `移入${escapeHtml(state.trashLabel)}`
               }</button>
           </div>`
        : "";

    return `
      <div class="residual-drawer">
        <div class="residual-drawer-head">
          <div class="residual-drawer-info">
            <span class="residual-drawer-title num">${escapeHtml(summaryTitle)}</span>
            <span class="residual-drawer-note">${escapeHtml(drawerNote)}</span>
          </div>
          <div class="residual-drawer-actions">
            ${nativeBtnHtml}
            ${quickBtnsHtml}
          </div>
        </div>
        ${tableHtml}
        ${skippedHtml}
        ${drawerFootHtml}
      </div>`;
  }

  // =========================================================================
  // 5. 系统状态（按需 Bento 仪表看板 + 实时活跃进程表，切页即停）
  // =========================================================================
  function formatUptimeZh(secs) {
    const total = Math.max(0, Math.floor(Number(secs) || 0));
    const days = Math.floor(total / 86400);
    const hours = Math.floor((total % 86400) / 3600);
    const mins = Math.floor((total % 3600) / 60);
    if (days > 0) return `已运行 ${days} 天 ${hours} 小时`;
    if (hours > 0) return `已运行 ${hours} 小时 ${mins} 分钟`;
    return `已运行 ${mins} 分钟`;
  }

  function formatSpeed(bytesPerSec) {
    return `${formatBytes(bytesPerSec)}/s`;
  }

  function buildNetSparkSvg(historyKib) {
    const raw = Array.isArray(historyKib) && historyKib.length > 0 ? historyKib : [0, 0];
    const pts = raw.length === 1 ? [raw[0], raw[0]] : raw;
    const maxVal = Math.max(16, ...pts);
    const w = 260;
    const h = 36;
    const stepX = w / Math.max(1, pts.length - 1);

    const coords = pts.map((v, idx) => {
      const x = (idx * stepX).toFixed(1);
      const norm = Math.max(0, Math.min(1, v / maxVal));
      const y = (h - 4 - norm * (h - 9)).toFixed(1);
      return `${x},${y}`;
    });
    const linePoints = coords.join(" ");
    const areaPoints = `0,${h} ${linePoints} ${w},${h}`;

    return `
      <svg class="net-spark-svg" viewBox="0 0 ${w} ${h}" preserveAspectRatio="none" aria-hidden="true">
        <defs>
          <linearGradient id="netSparkGrad" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stop-color="var(--accent)" stop-opacity="0.28" />
            <stop offset="100%" stop-color="var(--accent)" stop-opacity="0.02" />
          </linearGradient>
        </defs>
        <polygon points="${areaPoints}" fill="url(#netSparkGrad)" />
        <polyline points="${linePoints}" fill="none" stroke="var(--accent)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" />
      </svg>`;
  }

  function renderStatusPanel() {
    const container = document.getElementById("status-content");
    if (!container) return;

    const snap = state.statusSnapshot;
    if (!snap) {
      container.innerHTML = `
        <div class="hero-stage" style="padding:48px 24px;">
          <div class="hero-capy-emblem">
            <div class="hero-capy-aura"></div>
            ${HERO_CAPY_SVG}
          </div>
          <div class="hero-copy">
            <h2 class="hero-title" style="font-size:20px;">正在采集本机实时健康指标…</h2>
            <p class="hero-sub">实时采集 CPU、内存、磁盘与活跃进程状态，离开本页后自动停止采样。</p>
          </div>
        </div>`;
      return;
    }

    const hw = snap.hardware || {};
    const healthWarn = snap.health_score < 65;

    // CPU 20 柱分段均衡器（温和自适应量程，使常规 15%-40% 负载也有清晰起伏感）
    const cpuHist = (snap.cpu_history || []).slice(-20);
    const padCount = Math.max(0, 20 - cpuHist.length);
    const eqScaleMax = Math.max(50, ...cpuHist);
    const eqBarsHtml = Array.from({ length: padCount }, () => '<div class="eq-bar low" style="height:14%"></div>')
      .concat(
        cpuHist.map((val) => {
          const hPct = Math.max(14, Math.min(100, Math.round((val / eqScaleMax) * 100)));
          const cls = val >= 80 ? "high" : val < 3 ? "low" : "";
          return `<div class="eq-bar ${cls}" style="height:${hPct}%"></div>`;
        }),
      )
      .join("");

    const cpuChip =
      snap.load_avg_1m !== null && snap.load_avg_1m !== undefined
        ? `负载 ${snap.load_avg_1m.toFixed(2)}`
        : `${hw.cpu_cores || 1} 线程`;

    const memPct = Math.max(0, Math.min(100, Number(snap.memory_percent) || 0));
    const memWarn = memPct >= 82;
    const swapNote =
      snap.swap_used_bytes > 0 ? ` · 交换 ${formatBytes(snap.swap_used_bytes)}` : " · 零交换压力";

    // 本地磁盘卡片：展示主盘可用空间 + 最多 3 个卷的紧凑计量条
    const volumes = snap.volumes || [];
    const primaryVol = volumes.find((v) => v.is_system) || volumes[0] || null;
    const diskPrimaryAvail = primaryVol ? formatBytes(primaryVol.available_bytes) : "—";
    const diskChip = primaryVol ? `共 ${formatBytes(primaryVol.total_bytes)}` : "本地磁盘";
    const diskRowsHtml = volumes
      .slice(0, 3)
      .map((v) => {
        const pct = v.total_bytes > 0 ? Math.min(100, Math.round((v.used_bytes / v.total_bytes) * 100)) : 0;
        const warn = pct >= 88;
        return `
          <div class="disk-mini-row">
            <div class="disk-mini-meta num">
              <span>${escapeHtml(v.name)}</span>
              <span>已用 ${formatBytes(v.used_bytes)} / ${formatBytes(v.total_bytes)} (${pct}%)</span>
            </div>
            <div class="meter-bar-lg" style="height:6px;">
              <div class="meter-bar-lg-fill ${warn ? "warn" : "amber"}" style="width:${pct}%"></div>
            </div>
          </div>`;
      })
      .join("");

    const procs = (snap.top_processes || []).slice().sort((a, b) => {
      if (state.statusProcSort === "cpu") {
        return (Number(b.cpu_percent) || 0) - (Number(a.cpu_percent) || 0);
      }
      return (Number(b.memory_bytes) || 0) - (Number(a.memory_bytes) || 0);
    });
    const maxProcMem = Math.max(1, ...procs.map((p) => Number(p.memory_bytes) || 0));

    const procRowsHtml = procs
      .slice(0, 12)
      .map((p) => {
        const av = appAvatarMeta(p.name);
        const memRatio = Math.min(100, Math.round(((Number(p.memory_bytes) || 0) / maxProcMem) * 100));
        const cpuVal = Number(p.cpu_percent) || 0;
        const cpuRatio = Math.min(100, Math.round(cpuVal));
        const cpuWarn = cpuVal >= 40;
        const procIconHtml = p.icon_url
          ? `<img class="proc-icon-img" src="${escapeHtml(p.icon_url)}" width="20" height="20" alt="" />`
          : "";
        return `
          <div class="proc-row">
            <div class="proc-name-cell">
              <span class="proc-icon-wrap">
                <span class="proc-badge" style="background-color:${av.colorVar};">${escapeHtml(av.initial)}</span>
                ${procIconHtml}
              </span>
              <span class="proc-name-text" title="${escapeHtml(p.name)}">${escapeHtml(p.name)}</span>
            </div>
            <div class="proc-metric-cell num">
              <div class="proc-micro-track"><div class="proc-micro-fill" style="width:${memRatio}%"></div></div>
              <span>${formatBytes(p.memory_bytes)}</span>
            </div>
            <div class="proc-metric-cell num">
              <div class="proc-micro-track"><div class="proc-micro-fill ${cpuWarn ? "warn" : ""}" style="width:${cpuRatio}%"></div></div>
              <span>${cpuVal.toFixed(1)}%</span>
            </div>
            <span class="proc-pid-cell mono">${p.pid}</span>
          </div>`;
      })
      .join("");

    const cpuModelShort = String(hw.cpu_model || "").replace(/\s+/g, " ").trim();
    const cpuWarn = Number(snap.cpu_percent || 0) >= 75;
    const primaryDiskWarn =
      primaryVol && primaryVol.total_bytes > 0
        ? (primaryVol.used_bytes / primaryVol.total_bytes) * 100 >= 85
        : false;

    container.innerHTML = `
      <div class="status-bento-shell">
        <div class="status-bento-row-1">
          <article class="bento-card">
            <div class="bento-head">
              <span class="bento-label"><span class="bento-dot ${healthWarn ? "amber" : ""}" aria-hidden="true"></span>系统健康</span>
              <span class="bento-chip num">${escapeHtml(formatUptimeZh(hw.uptime_secs))}</span>
            </div>
            <div class="bento-health-body">
              <div class="bento-health-left">
                <div class="bento-kpi-line">
                  <span class="bento-kpi bento-kpi-hero num">${snap.health_score}</span>
                  <span class="bento-kpi-status ${healthWarn ? "warn" : ""}">${escapeHtml(snap.health_label)}</span>
                </div>
                <span class="bento-sub">${escapeHtml(snap.health_note)}</span>
                <div class="bento-hw-chips">
                  ${cpuModelShort ? `<span class="bento-chip" title="${escapeHtml(cpuModelShort)}">${escapeHtml(cpuModelShort)}</span>` : ""}
                  <span class="bento-chip num">${hw.cpu_cores || 1} 核</span>
                  <span class="bento-chip num">${formatBytes(hw.total_memory_bytes || snap.memory_total_bytes)}</span>
                  <span class="bento-chip">${escapeHtml(hw.os_display || state.os)}</span>
                </div>
              </div>
              <div class="bento-capy-badge ${healthWarn ? "warn" : ""}" aria-hidden="true">
                <div class="hero-capy-aura"></div>
                ${HERO_CAPY_SVG}
              </div>
            </div>
          </article>

          <article class="bento-card">
            <div class="bento-head">
              <span class="bento-label"><span class="bento-dot ${cpuWarn ? "amber" : ""}" aria-hidden="true"></span>处理器 CPU</span>
              <span class="bento-chip num">${escapeHtml(cpuChip)}</span>
            </div>
            <div class="bento-kpi-line">
              <span class="bento-kpi num">${Number(snap.cpu_percent || 0).toFixed(1)}<span class="bento-kpi-unit">%</span></span>
            </div>
            <div class="bento-visual-slot">
              <div class="eq-chart" aria-hidden="true">${eqBarsHtml}</div>
            </div>
            <span class="bento-sub num">用户 ${Number(snap.cpu_user_percent || 0).toFixed(1)}% · 系统 ${Number(snap.cpu_sys_percent || 0).toFixed(1)}%</span>
          </article>

          <article class="bento-card">
            <div class="bento-head">
              <span class="bento-label"><span class="bento-dot ${memWarn ? "amber" : ""}" aria-hidden="true"></span>物理内存</span>
              <span class="bento-chip num">共 ${formatBytes(snap.memory_total_bytes)}</span>
            </div>
            <div class="bento-kpi-line">
              <span class="bento-kpi num">${memPct.toFixed(1)}<span class="bento-kpi-unit">%</span></span>
            </div>
            <div class="bento-visual-slot">
              <div class="meter-bar-lg">
                <div class="meter-bar-lg-fill ${memWarn ? "warn" : "amber"}" style="width:${memPct.toFixed(1)}%"></div>
              </div>
            </div>
            <span class="bento-sub num">已用 ${formatBytes(snap.memory_used_bytes)}${escapeHtml(swapNote)}</span>
          </article>
        </div>

        <div class="status-bento-row-2">
          <article class="bento-card">
            <div class="bento-head">
              <span class="bento-label"><span class="bento-dot ${primaryDiskWarn ? "amber" : ""}" aria-hidden="true"></span>本地磁盘</span>
              <span class="bento-chip num">${escapeHtml(diskChip)}</span>
            </div>
            <div class="bento-kpi-line">
              <span class="bento-kpi num">余 ${escapeHtml(diskPrimaryAvail)}</span>
            </div>
            <div class="disk-mini-list">${diskRowsHtml || '<span class="bento-sub">暂无已挂载磁盘卷信息</span>'}</div>
          </article>

          <article class="bento-card">
            <div class="bento-head">
              <span class="bento-label"><span class="bento-dot" aria-hidden="true"></span>实时网络</span>
              <span class="bento-chip">${escapeHtml(snap.net_interface || "网络")}</span>
            </div>
            <div class="bento-kpi-line">
              <span class="bento-kpi num">↓ ${escapeHtml(formatSpeed(snap.net_rx_bytes_per_sec))}</span>
            </div>
            ${buildNetSparkSvg(snap.net_history_kib)}
            <span class="bento-sub num">上传 ↑ ${escapeHtml(formatSpeed(snap.net_tx_bytes_per_sec))}</span>
          </article>
        </div>
      </div>

      <section class="proc-card" aria-label="活跃进程排行">
        <div class="proc-card-head">
          <div class="proc-head-left">
            <h2 class="proc-title num">活跃进程（共 ${snap.process_count} 个）</h2>
            <span class="proc-live-note">每 1.5 秒实时刷新</span>
          </div>
          <div class="seg-switch" role="tablist" aria-label="进程排序">
            <button class="seg-switch-btn ${state.statusProcSort === "mem" ? "active" : ""}" type="button" data-status-sort="mem">按内存</button>
            <button class="seg-switch-btn ${state.statusProcSort === "cpu" ? "active" : ""}" type="button" data-status-sort="cpu">按 CPU</button>
          </div>
        </div>
        <div class="proc-table-head">
          <span>进程名称</span>
          <span>内存占用</span>
          <span>CPU 占比</span>
          <span>PID</span>
        </div>
        <div>${procRowsHtml}</div>
      </section>`;
    syncLoadedNativeIcons(container);
  }

  // =========================================================================
  // 6 & 7. 白名单与诊断设置
  // =========================================================================
  function renderWhitelistPanel() {
    const entries = (state.config.whitelist && state.config.whitelist.entries) || [];
    const countBadge = document.getElementById("nav-whitelist-count");
    if (countBadge) {
      countBadge.textContent = String(entries.length);
      countBadge.classList.toggle("hidden", entries.length === 0);
      requestAnimationFrame(() => updatePillIndicator(true));
    }

    const container = document.getElementById("whitelist-content");
    if (!container) return;

    if (entries.length === 0) {
      container.innerHTML = `
        <div class="hero-stage" style="padding:48px 24px;">
          <div class="hero-copy">
            <h2 class="hero-title" style="font-size:19px;">暂无自定义白名单</h2>
            <p class="hero-sub">系统核心目录、桌面/文档/下载根目录本体以及 .git / .ssh 已内置硬编码保护；如有不想被清理的特定项目或缓存目录，可在上方添加。</p>
          </div>
        </div>`;
      return;
    }

    const rows = entries
      .map(
        (path) => `
        <div class="check-row" style="grid-template-columns: minmax(0, 1fr) auto;">
          <div class="check-row-body">
            <span class="check-row-title" title="${escapeHtml(path)}">${escapeHtml(baseName(path))}</span>
            <span class="check-row-path mono" title="${escapeHtml(path)}">${escapeHtml(path)}</span>
          </div>
          <div class="row-hover-actions always-visible">
            <button class="btn btn-xs btn-ghost" type="button" data-reveal-path="${escapeHtml(path)}">定位</button>
            <button class="btn btn-xs btn-danger-soft" type="button" data-remove-whitelist="${escapeHtml(path)}">移除</button>
          </div>
        </div>`,
      )
      .join("");

    container.innerHTML = `
      <section class="group-section">
        <div class="group-head">
          <div class="group-head-left">
            <h2 class="group-title">自定义受保护路径</h2>
            <span class="group-meta num">${entries.length} 项</span>
          </div>
          <span class="group-note">扫描跳过且删除前由 PathGuard 二次强拦截</span>
        </div>
        <div class="group-card">${rows}</div>
      </section>`;
  }

  function renderDiagnosticsPanel() {
    const opBox = document.getElementById("op-log-box");
    const appBox = document.getElementById("app-log-box");
    const opCount = document.getElementById("op-log-count");
    const appCount = document.getElementById("app-log-count");

    if (opCount) opCount.textContent = `${state.opLogs.length} 条`;
    if (appCount) appCount.textContent = `${state.appLogs.length} 条`;
    if (opBox) {
      opBox.textContent =
        state.opLogs.length > 0 ? state.opLogs.join("\n") : "(暂无清理操作记录)";
    }
    if (appBox) {
      appBox.textContent =
        state.appLogs.length > 0 ? state.appLogs.join("\n") : "(暂无运行日志)";
    }

    const meta = document.getElementById("settings-env-meta");
    if (meta) {
      if (state.initialized) {
        const osLabel = state.os === "macos" ? "macOS" : state.os === "windows" ? "Windows" : state.os;
        const trayNote = state.config.minimize_to_tray !== false
          ? "托盘按需驻留（收起 0% CPU）"
          : "关窗即彻底退出 (0 MB)";
        meta.textContent = `MintDisk v${state.version} · ${osLabel}${state.arch ? ` (${state.arch})` : ""} · ${trayNote} · 数据目录 ${shortenPath(state.dataDir)}`;
      } else {
        meta.textContent = `MintDisk v${state.version} · 按需托盘与零无感常驻`;
      }
    }

    const fdaCard = document.getElementById("mac-fda-card");
    if (fdaCard) {
      fdaCard.classList.toggle("hidden", state.os !== "macos");
    }
    renderUpdateCard();
    renderSelfUninstallCard();
  }

  function renderSelfUninstallCard() {
    const descEl = document.getElementById("self-uninstall-desc");
    const dataPathEl = document.getElementById("self-uninstall-data-path");
    const openBtn = document.getElementById("btn-self-uninstall-open");
    const confirmBar = document.getElementById("self-uninstall-confirm");
    const confirmText = document.getElementById("self-uninstall-confirm-text");
    const confirmBtn = document.getElementById("btn-self-uninstall-confirm");
    if (!descEl || !openBtn || !confirmBar) return;

    if (state.uninstallMode === "windows_installer") {
      descEl.textContent =
        "将自动结束托盘进程、静默执行官方卸载程序并清理快捷方式与 PATH 环境变量，无需手动点向导。";
      if (confirmText) {
        confirmText.textContent =
          "确认立即卸载 MintDisk？将自动退出托盘并在后台静默完成卸载。";
      }
    } else if (state.uninstallMode === "macos_app_bundle") {
      descEl.textContent =
        "将自动停止监控与顶部菜单栏托盘，并把 MintDisk.app 安全移入废纸篓后退出。";
      if (confirmText) {
        confirmText.textContent =
          "确认立即卸载 MintDisk？将把 MintDisk.app 移入废纸篓并自动关闭程序。";
      }
    } else {
      descEl.textContent =
        "当前为绿色便携模式：将停止托盘并打开程序所在文件夹，关闭后直接删除文件夹即可。";
      if (confirmText) {
        confirmText.textContent =
          "确认立即清理并打开程序目录？窗口随后会自动关闭。";
      }
    }

    if (dataPathEl && state.dataDir) {
      dataPathEl.textContent = `默认不勾选以保留审计历史；勾选后将一并清理 ${shortenPath(state.dataDir)}。`;
    }

    openBtn.disabled = state.selfUninstalling;
    if (confirmBtn) {
      confirmBtn.disabled = state.selfUninstalling;
      confirmBtn.textContent = state.selfUninstalling ? "正在卸载…" : "确认卸载";
    }
    confirmBar.classList.toggle("hidden", !state.selfUninstallConfirmOpen);
  }

  function renderUpdateCard() {
    const badgeEl = document.getElementById("update-version-badge");
    const titleEl = document.getElementById("update-status-title");
    const descEl = document.getElementById("update-status-desc");
    const actionsEl = document.getElementById("update-actions-slot");
    const progWrap = document.getElementById("update-progress-wrap");
    const progText = document.getElementById("update-progress-text");
    const progFill = document.getElementById("update-progress-fill");
    const notesBox = document.getElementById("update-notes-box");
    const navDot = document.getElementById("nav-update-dot");
    if (!titleEl || !descEl || !actionsEl) return;

    if (badgeEl) badgeEl.textContent = `v${state.version}`;
    const u = state.update;
    const hasAvailable = Boolean(u.result && u.result.status === "available");
    if (navDot) navDot.classList.toggle("hidden", !hasAvailable);

    const isWinSilent = state.os === "windows" && state.isInstalledMode;
    const upgradeBtnLabel = isWinSilent
      ? "一键静默升级"
      : state.os === "macos"
        ? "下载并打开镜像"
        : "下载并安装";

    if (u.downloading) {
      titleEl.textContent = `正在升级至新版本 v${(u.result && u.result.latest_version) || ""}…`;
      descEl.textContent = isWinSilent
        ? "正在流式下载并校验 SHA-256，校验通过后自动静默覆盖升级并重开 MintDisk。"
        : "正在流式下载并同步计算 SHA-256 摘要，校验通过后自动拉起升级。";
      actionsEl.innerHTML = '<button class="btn btn-xs btn-subtle" type="button" disabled>下载校验中…</button>';
      if (progWrap) {
        progWrap.classList.remove("hidden");
        const got = u.progress ? Number(u.progress.downloaded_bytes) || 0 : 0;
        const total = u.progress && u.progress.total_bytes ? Number(u.progress.total_bytes) : 0;
        const pct = total > 0 ? Math.min(100, Math.round((got / total) * 100)) : 28;
        if (progText) {
          progText.textContent = total > 0
            ? `已下载 ${formatBytes(got)} / ${formatBytes(total)} (${pct}%)`
            : `已下载 ${formatBytes(got)}…`;
        }
        if (progFill) progFill.style.width = `${pct}%`;
      }
    } else if (u.downloaded) {
      const shaShort = String(u.downloaded.sha256 || "").slice(0, 12);
      titleEl.textContent = `SHA-256 校验通过，正在启动升级…`;
      descEl.textContent = `已校验 ${baseName(u.downloaded.path)} · ${formatBytes(u.downloaded.size_bytes)} · 摘要 ${shaShort}…`;
      actionsEl.innerHTML = `
        <button class="btn btn-pill-primary btn-xs-pill" type="button" data-apply-update="1">重试启动升级</button>`;
      if (progWrap) progWrap.classList.add("hidden");
    } else if (u.checking) {
      titleEl.textContent = "正在通过 HTTPS 检查官方最新版本…";
      descEl.textContent = "直连 GitHub Releases 官方清单，使用系统根证书与系统代理。";
      actionsEl.innerHTML = '<button class="btn btn-xs btn-subtle" type="button" disabled>检查中…</button>';
      if (progWrap) progWrap.classList.add("hidden");
    } else if (u.result) {
      if (progWrap) progWrap.classList.add("hidden");
      const r = u.result;
      if (r.status === "available") {
        const assetSize = r.asset && r.asset.size_bytes ? ` · ${formatBytes(r.asset.size_bytes)}` : "";
        titleEl.textContent = `发现新版本 v${r.latest_version}`;
        descEl.textContent = isWinSilent
          ? `当前 v${r.current_version} → v${r.latest_version}${assetSize}（下载并校验 SHA-256 后自动静默覆盖并重开）`
          : `当前 v${r.current_version} → v${r.latest_version}${assetSize}（下载并校验 SHA-256 后自动拉起并退出旧版）`;
        const notesBtn = r.release_url
          ? `<button class="btn btn-xs btn-subtle" type="button" data-open-release-url="${escapeHtml(r.release_url)}">发版说明</button>`
          : "";
        actionsEl.innerHTML = `
          ${notesBtn}
          <button class="btn btn-pill-primary btn-xs-pill" type="button" data-apply-update="1">${upgradeBtnLabel}</button>`;
      } else if (r.status === "up_to_date") {
        titleEl.textContent = `当前已是最新版本（v${r.current_version}）`;
        descEl.textContent = r.latest_version
          ? `已核对官方最新发版 v${r.latest_version}，无需更新。`
          : "当前运行的就是最新版本。";
        actionsEl.innerHTML = '<button class="btn btn-xs btn-subtle" type="button" data-check-updates="1">检查更新</button>';
      } else if (r.status === "no_release_published") {
        titleEl.textContent = `当前为最新版本（v${r.current_version}）`;
        descEl.textContent = "GitHub 仓库尚未发布正式 Release 版本包，发布后点击即可一键校验升级。";
        actionsEl.innerHTML = '<button class="btn btn-xs btn-subtle" type="button" data-check-updates="1">检查更新</button>';
      } else {
        titleEl.textContent = `发现新版本 v${r.latest_version || ""}`;
        descEl.textContent = `当前平台（${r.target_key}）安装包尚未上传，可前往发布页查看。`;
        const releaseBtn = r.release_url
          ? `<button class="btn btn-xs btn-subtle" type="button" data-open-release-url="${escapeHtml(r.release_url)}">前往发布页</button>`
          : "";
        actionsEl.innerHTML = `${releaseBtn}<button class="btn btn-xs btn-subtle" type="button" data-check-updates="1">重新检查</button>`;
      }
    } else {
      if (progWrap) progWrap.classList.add("hidden");
      titleEl.textContent = "等待检查更新";
      descEl.textContent = "点击右侧「检查更新」主动核对官方 GitHub Releases 最新版本。";
      actionsEl.innerHTML = '<button class="btn btn-xs btn-subtle" type="button" data-check-updates="1">检查更新</button>';
    }

    if (notesBox) {
      const notesText = u.result && u.result.status === "available" && u.result.notes ? u.result.notes.trim() : "";
      if (notesText) {
        notesBox.textContent = notesText;
        notesBox.classList.remove("hidden");
      } else {
        notesBox.textContent = "";
        notesBox.classList.add("hidden");
      }
    }
  }

  // =========================================================================
  // 底部悬浮清理确认条 & 强制二次确认弹窗
  // =========================================================================
  function renderSelectionActionBar() {
    const bar = document.getElementById("selection-action-bar");
    const summaryEl = document.getElementById("action-bar-summary");
    const hintEl = document.getElementById("action-bar-mode-hint");
    const confirmBtn = document.getElementById("btn-open-confirm");
    if (!bar) return;

    const scope = state.activeTab;
    const map = state.selected[scope];
    if (!map || map.size === 0) {
      bar.classList.add("hidden");
      const aw = document.querySelector(".analyze-workspace");
      if (aw) aw.classList.remove("has-footer");
      return;
    }

    let totalBytes = 0;
    for (const item of map.values()) {
      totalBytes += Number(item.size_bytes) || 0;
    }

    summaryEl.textContent = `已选 ${map.size} 项`;
    hintEl.textContent = `默认移入系统${state.trashLabel}，随时可放回原处`;
    confirmBtn.textContent = `移入${state.trashLabel} · ${formatBytes(totalBytes)}`;
    bar.classList.remove("hidden");

    const aw = document.querySelector(".analyze-workspace");
    if (aw) aw.classList.add("has-footer");
  }

  function openConfirmModal() {
    const scope = state.activeTab;
    const map = state.selected[scope];
    if (!map || map.size === 0) return;

    const items = Array.from(map.values());
    let totalBytes = 0;
    for (const it of items) totalBytes += Number(it.size_bytes) || 0;

    state.pendingConfirm = { scope, items, totalBytes };

    const permCheck = document.getElementById("confirm-permanent-check");
    permCheck.checked = false;
    updateConfirmModalMode();

    const listEl = document.getElementById("confirm-path-list");
    listEl.innerHTML = items
      .map(
        (it) =>
          `<li><span>${escapeHtml(shortenPath(it.path))}</span><strong>${formatBytes(it.size_bytes)}</strong></li>`,
      )
      .join("");

    document.getElementById("confirm-modal").classList.remove("hidden");
  }

  function updateConfirmModalMode() {
    const pending = state.pendingConfirm;
    if (!pending) return;

    const isPermanent = document.getElementById("confirm-permanent-check").checked;
    const summaryBox = document.getElementById("confirm-summary-box");
    const execBtn = document.getElementById("btn-confirm-execute");

    if (isPermanent) {
      summaryBox.style.background = "var(--danger-soft)";
      summaryBox.style.color = "var(--danger)";
      summaryBox.textContent = `高风险永久删除：共选中 ${pending.items.length} 项（${formatBytes(pending.totalBytes)}），抹除后无法从${state.trashLabel}找回！`;
      execBtn.className = "btn btn-danger";
      execBtn.textContent = "确认永久删除";
    } else {
      summaryBox.style.background = "var(--accent-soft)";
      summaryBox.style.color = "var(--accent-ink)";
      summaryBox.textContent = `共选中 ${pending.items.length} 项，预计释放 ${formatBytes(pending.totalBytes)}，将安全移入系统${state.trashLabel}。`;
      execBtn.className = "btn btn-pill-primary btn-sm-pill";
      execBtn.textContent = `确认移入${state.trashLabel}`;
    }
  }

  function closeConfirmModal() {
    state.pendingConfirm = null;
    document.getElementById("confirm-modal").classList.add("hidden");
  }

  function executeConfirmedDelete() {
    const pending = state.pendingConfirm;
    if (!pending) return;

    const isPermanent = document.getElementById("confirm-permanent-check").checked;
    const moduleName =
      pending.scope === "analyze"
        ? "analyzer"
        : pending.scope === "purge"
          ? "purge"
          : pending.scope === "uninstall"
            ? "uninstall"
            : "cache";

    const scanRoot =
      pending.scope === "analyze" && state.analyzeView ? state.analyzeView.root_path : null;

    postCommand({
      type: "execute_delete",
      scope: pending.scope,
      module: moduleName,
      mode: isPermanent ? "permanent" : "trash",
      items: pending.items.map((it) => ({
        path: it.path,
        expected_bytes: Number(it.size_bytes) || 0,
      })),
      scan_root: scanRoot,
    });
    closeConfirmModal();
  }

  function applyCleanSelectionDefaults(scope, candidates) {
    const map = state.selected[scope];
    map.clear();
    for (const item of candidates) {
      if (item.default_selected) {
        map.set(item.path, { path: item.path, size_bytes: item.size_bytes });
      }
    }
  }

  function recalcReportTotals(report) {
    report.total_reclaimable_bytes = report.candidates.reduce(
      (sum, c) => sum + (Number(c.size_bytes) || 0),
      0,
    );
    report.default_selected_bytes = report.candidates
      .filter((c) => c.default_selected)
      .reduce((sum, c) => sum + (Number(c.size_bytes) || 0), 0);
  }

  function handleDeleteComplete(scope, report) {
    const deletedSet = new Set(
      report.outcomes.filter((o) => o.status === "deleted").map((o) => o.path),
    );
    const failedItems = report.outcomes.filter((o) => o.status !== "deleted");

    if (state.selected[scope]) {
      for (const path of deletedSet) {
        state.selected[scope].delete(path);
      }
    }

    if (scope === "purge" && state.purgeReport) {
      state.purgeReport.candidates = state.purgeReport.candidates.filter(
        (c) => !deletedSet.has(c.path),
      );
      recalcReportTotals(state.purgeReport);
      renderCandidateGroups("purge", state.purgeReport);
    } else if (scope === "clean" && state.cleanReport) {
      state.cleanReport.candidates = state.cleanReport.candidates.filter(
        (c) => !deletedSet.has(c.path),
      );
      recalcReportTotals(state.cleanReport);
      renderCandidateGroups("clean", state.cleanReport);
    } else if (scope === "uninstall") {
      let removedMainApp = false;
      for (const [appId, inspect] of state.appInspects.entries()) {
        const before = inspect.items.length;
        inspect.items = inspect.items.filter((it) => {
          if (deletedSet.has(it.path)) {
            if (it.kind === "application") removedMainApp = true;
            return false;
          }
          return true;
        });
        if (inspect.items.length !== before) {
          inspect.total_bytes = inspect.items.reduce((s, it) => s + (Number(it.size_bytes) || 0), 0);
          inspect.residual_bytes = inspect.items
            .filter((it) => it.kind !== "application")
            .reduce((s, it) => s + (Number(it.size_bytes) || 0), 0);
          state.appInspects.set(appId, inspect);
        }
      }
      if (removedMainApp && state.appsReport) {
        state.appsReport.apps = state.appsReport.apps.filter(
          (a) => !a.install_path || !deletedSet.has(a.install_path),
        );
      }
      renderUninstallPanel();
    } else if (scope === "analyze" && state.analyzeView) {
      state.analyzeView.children = state.analyzeView.children.filter(
        (c) => !deletedSet.has(c.path),
      );
      state.analyzeView.top_files = state.analyzeView.top_files.filter(
        (f) => !deletedSet.has(f.path),
      );
      renderAnalyzeView();
    }

    state.notices[scope] = {
      tone: "info",
      text: `清理完成：成功 ${report.succeeded} 项（释放 ${formatBytes(report.reclaimed_bytes)}）${
        report.blocked > 0 ? `，安全拦截 ${report.blocked} 项` : ""
      }${report.failed > 0 ? `，失败跳过 ${report.failed} 项` : ""}。已写入操作审计日志。`,
    };

    if (failedItems.length > 0) {
      const detail = failedItems
        .map((f) => `${f.path} -> ${f.reason || f.status}`)
        .join(" | ");
      state.errors[scope] = `部分条目未删除（已安全跳过）：${detail}`;
    } else {
      state.errors[scope] = null;
    }

    renderBanners(scope);
    renderSelectionActionBar();
  }

  // =========================================================================
  // 扫描触发函数
  // =========================================================================
  function triggerAnalyzeScan(overridePath) {
    const path = (overridePath || getAnalyzeTargetPath()).trim();
    if (!path) {
      state.errors.analyze = "请先选择一个磁盘卷或目录再开始分析";
      renderBanners("analyze");
      return;
    }
    setAnalyzeTargetPath(path);
    state.errors.analyze = null;
    state.notices.analyze = null;
    state.scanningScope = "analyze";
    state.analyzeProgress = null;
    renderBanners("analyze");
    renderScanControls("analyze");
    postCommand({ type: "start_analyze", path, top_files_limit: 100 });
  }

  function triggerCleanScan() {
    const { includeCaches, includeInstallers, installerDays } = state.cleanOpts;
    if (!includeCaches && !includeInstallers) {
      state.errors.clean = "请至少开启「安全应用缓存」或「下载 / 桌面旧安装包」其中一项";
      renderBanners("clean");
      return;
    }
    state.errors.clean = null;
    state.notices.clean = null;
    state.scanningScope = "clean";
    renderBanners("clean");
    renderScanControls("clean");
    postCommand({
      type: "start_clean",
      include_installers: includeInstallers,
      include_caches: includeCaches,
      installer_days: installerDays,
    });
  }

  function triggerPurgeScan() {
    const rawPath = getPurgeTargetPath();
    const days = state.purgeOpts.activeDays;
    const includeXcode = state.os === "macos" && state.purgeOpts.includeXcode;
    if (!rawPath && !includeXcode) {
      state.errors.purge = "请先选择代码仓库根目录再开始扫描";
      renderBanners("purge");
      return;
    }
    state.errors.purge = null;
    state.notices.purge = null;
    state.scanningScope = "purge";
    renderBanners("purge");
    renderScanControls("purge");
    postCommand({
      type: "start_purge",
      roots: rawPath ? [rawPath] : [],
      active_project_days: days,
      include_xcode: includeXcode,
    });
  }

  // =========================================================================
  // 接收来自 Rust 后端的事件
  // =========================================================================
  window.__MINTDISK_RECEIVE__ = function receiveBackendEvent(evt) {
    if (!evt || !evt.type) return;

    switch (evt.type) {
      case "init_data": {
        state.version = evt.version;
        state.os = evt.os || "macos";
        state.arch = evt.arch || "";
        state.trashLabel = evt.trash_label || "废纸篓";
        state.homeDir = evt.home_dir || "";
        state.dataDir = evt.data_dir || "";
        state.logsDir = evt.logs_dir || "";
        state.fdaSettingsUrl = evt.fda_settings_url || null;
        state.volumes = evt.volumes || [];
        state.quickTargets = evt.quick_targets || [];
        state.config = evt.config || state.config;
        state.isInstalledMode = Boolean(evt.is_installed_mode);
        state.uninstallMode = evt.uninstall_mode || "portable";

        document.documentElement.setAttribute("data-os", state.os);
        const safetyText = document.getElementById("safety-pill-text");
        if (safetyText) safetyText.textContent = `进${state.trashLabel}`;
        document.querySelectorAll(".trash-name-inline").forEach((el) => {
          el.textContent = state.trashLabel;
        });

        // 仅在首次初始化且输入框为空时填入默认路径，绝不覆写用户手动输入
        if (!state.initialized) {
          if (!getAnalyzeTargetPath()) {
            setAnalyzeTargetPath(evt.default_analyze_dir || state.homeDir);
          }
          if (!getPurgeTargetPath()) {
            setPurgeTargetPath(evt.default_purge_dir || state.homeDir);
          }

          state.purgeOpts.activeDays = Number(state.config.active_project_days ?? 7);
          state.purgeOpts.includeXcode = state.os === "macos";
          state.cleanOpts.installerDays = Number(state.config.old_installer_days ?? 30);

          document.getElementById("setting-theme").value = state.config.theme || "dark";
          document.getElementById("setting-active-days").value = String(
            state.config.active_project_days ?? 7,
          );
          document.getElementById("setting-installer-days").value = String(
            state.config.old_installer_days ?? 30,
          );
          const autoUpdateEl = document.getElementById("setting-auto-update");
          if (autoUpdateEl) {
            autoUpdateEl.checked = state.config.check_updates_on_launch !== false;
          }
          const trayToggleEl = document.getElementById("setting-minimize-to-tray");
          if (trayToggleEl) {
            trayToggleEl.checked = state.config.minimize_to_tray !== false;
          }
          state.initialized = true;
        }

        applyTheme(state.config.theme || "dark");
        if (!state.analyzeView) renderAnalyzeHero();
        if (!state.cleanReport) renderCleanHero();
        if (!state.purgeReport) renderPurgeHero();
        renderWhitelistPanel();
        renderDiagnosticsPanel();
        renderSelectionActionBar();
        requestAnimationFrame(() => updatePillIndicator(true));
        break;
      }
      case "folder_picked": {
        const el = document.getElementById(evt.target_field);
        if (el) el.value = evt.path;
        if (evt.target_field === "analyze-path-input") {
          if (state.analyzeView) {
            triggerAnalyzeScan(evt.path);
          } else {
            renderAnalyzeHero();
          }
        } else if (evt.target_field === "purge-path-input" && !state.purgeReport) {
          renderPurgeHero();
        }
        break;
      }
      case "analyze_progress": {
        state.analyzeProgress = evt.progress;
        renderScanControls("analyze");
        break;
      }
      case "analyze_view": {
        const wasScanning = state.scanningScope === "analyze";
        if (wasScanning) {
          state.scanningScope = null;
          state.analyzeProgress = null;
          state.selected.analyze.clear();
        }
        state.analyzeView = evt.view;
        state.errors.analyze = null;
        renderScanControls("analyze");
        renderBanners("analyze");
        renderAnalyzeView();
        renderSelectionActionBar();
        break;
      }
      case "purge_complete": {
        state.scanningScope = null;
        state.purgeReport = evt.report;
        state.errors.purge = null;
        applyCleanSelectionDefaults("purge", evt.report.candidates);
        renderScanControls("purge");
        renderBanners("purge");
        renderCandidateGroups("purge", evt.report);
        renderSelectionActionBar();
        break;
      }
      case "clean_complete": {
        state.scanningScope = null;
        state.cleanReport = evt.report;
        state.errors.clean = null;
        applyCleanSelectionDefaults("clean", evt.report.candidates);
        renderScanControls("clean");
        renderBanners("clean");
        renderCandidateGroups("clean", evt.report);
        renderSelectionActionBar();
        break;
      }
      case "apps_list": {
        state.scanningScope = null;
        state.appsLoaded = true;
        state.appsReport = evt.report;
        state.errors.uninstall = null;
        renderScanControls("uninstall");
        renderBanners("uninstall");
        renderUninstallPanel();
        break;
      }
      case "app_inspect": {
        const report = evt.report;
        if (report && report.app && report.app.id) {
          state.loadingAppIds.delete(report.app.id);
          state.appInspects.set(report.app.id, report);
          renderUninstallPanel();
        }
        break;
      }
      case "monitor_snapshot": {
        state.statusSnapshot = evt.snapshot;
        if (state.activeTab === "status") {
          renderStatusPanel();
        }
        break;
      }
      case "scan_cancelled": {
        const prev = state.scanningScope;
        state.scanningScope = null;
        state.analyzeProgress = null;
        if (prev) {
          state.notices[prev] = { tone: "warn", text: "扫描已按要求立即停止。" };
          renderScanControls(prev);
          renderBanners(prev);
          if (prev === "analyze" && !state.analyzeView) renderAnalyzeHero();
          if (prev === "clean" && !state.cleanReport) renderCleanHero();
          if (prev === "purge" && !state.purgeReport) renderPurgeHero();
        }
        break;
      }
      case "delete_complete": {
        handleDeleteComplete(evt.scope, evt.report);
        break;
      }
      case "config_updated": {
        state.config = evt.config;
        applyTheme(state.config.theme);
        renderWhitelistPanel();
        renderDiagnosticsPanel();
        break;
      }
      case "switch_tab": {
        if (evt.tab && typeof switchTab === "function") {
          switchTab(evt.tab);
        }
        break;
      }
      case "diagnostics_data": {
        state.diagnosticsReport = evt.report || "";
        state.appLogs = evt.app_logs || [];
        state.opLogs = evt.op_logs || [];
        renderDiagnosticsPanel();
        break;
      }
      case "export_done": {
        state.notices.diagnostics = {
          tone: "info",
          text: `脱敏诊断报告已导出至：${evt.path}`,
        };
        renderBanners("diagnostics");
        break;
      }
      case "update_check_result": {
        state.update.checking = false;
        state.update.result = evt.result;
        if (evt.manual && evt.result && evt.result.status === "up_to_date") {
          state.notices.diagnostics = {
            tone: "info",
            text: `已是最新版本（v${evt.result.current_version}）。`,
          };
          renderBanners("diagnostics");
        }
        renderUpdateCard();
        break;
      }
      case "update_download_progress": {
        state.update.downloading = true;
        state.update.progress = evt.progress;
        renderUpdateCard();
        break;
      }
      case "update_downloaded": {
        state.update.downloading = false;
        state.update.downloaded = evt.installer;
        renderUpdateCard();
        break;
      }
      case "action_notice": {
        if (evt.scope && Object.prototype.hasOwnProperty.call(state.notices, evt.scope)) {
          state.notices[evt.scope] = { tone: "info", text: evt.message };
          renderBanners(evt.scope);
        }
        break;
      }
      case "action_error": {
        if (state.scanningScope === evt.scope) {
          state.scanningScope = null;
          state.analyzeProgress = null;
          renderScanControls(evt.scope);
          if (evt.scope === "analyze" && !state.analyzeView) renderAnalyzeHero();
          if (evt.scope === "clean" && !state.cleanReport) renderCleanHero();
          if (evt.scope === "purge" && !state.purgeReport) renderPurgeHero();
        }
        if (evt.scope === "diagnostics") {
          state.update.checking = false;
          state.update.downloading = false;
          state.selfUninstalling = false;
          renderUpdateCard();
          renderSelfUninstallCard();
        }
        const targetScope = Object.prototype.hasOwnProperty.call(state.errors, evt.scope)
          ? evt.scope
          : "global";
        state.errors[targetScope] = evt.message;
        renderBanners(targetScope);
        break;
      }
      default:
        break;
    }
  };

  // =========================================================================
  // 交互事件绑定（包含树图 ↔ 左侧目录联动、窗口拖拽与勾选同步）
  // =========================================================================
  function setLinkedHover(nodeId) {
    document.querySelectorAll(".is-hovered").forEach((el) => el.classList.remove("is-hovered"));
    if (nodeId === null || nodeId === undefined) return;
    document
      .querySelectorAll(`[data-hover-id="${nodeId}"]`)
      .forEach((el) => el.classList.add("is-hovered"));
  }

  function refreshScopeListCheckboxes(scope) {
    const map = state.selected[scope];
    if (!map) return;
    document
      .querySelectorAll(`.row-checkbox[data-select-scope="${scope}"]`)
      .forEach((cb) => {
        const checked = map.has(cb.dataset.path);
        cb.checked = checked;
        const row = cb.closest(".rail-row, .treemap-tile");
        if (row) row.classList.toggle("is-selected", checked);
      });
    if (scope === "clean" || scope === "purge") {
      syncSelectionPresetButtons(scope);
    } else if (scope === "uninstall") {
      renderUninstallPanel();
    }
  }

  function bindStaticEvents() {
    // 捕获原生应用图标加载成功/失败事件（零闪烁切换真实彩色图标，失败平滑退回字母徽标）
    document.addEventListener(
      "load",
      (ev) => {
        const el = ev.target;
        if (!el || el.tagName !== "IMG") return;
        if (el.classList.contains("app-icon-img") || el.classList.contains("proc-icon-img")) {
          const wrap = el.closest(".app-icon-wrap, .proc-icon-wrap");
          if (wrap) wrap.classList.add("icon-loaded");
        }
      },
      true,
    );
    document.addEventListener(
      "error",
      (ev) => {
        const el = ev.target;
        if (!el || el.tagName !== "IMG") return;
        if (el.classList.contains("app-icon-img") || el.classList.contains("proc-icon-img")) {
          const wrap = el.closest(".app-icon-wrap, .proc-icon-wrap");
          if (wrap) wrap.classList.remove("icon-loaded");
          el.remove();
        }
      },
      true,
    );

    // 顶部空白区域拖拽移动原生窗口（macOS 无边框一体标题栏体验）
    const dragRegion = document.getElementById("app-drag-region");
    if (dragRegion) {
      dragRegion.addEventListener("mousedown", (ev) => {
        if (ev.button !== 0) return;
        if (ev.target.closest("button, input, select, a, .pill-nav")) return;
        postCommand({ type: "start_window_drag" });
      });
    }

    // 顶部悬浮胶囊导航
    document.querySelectorAll(".pill-tab").forEach((btn) => {
      btn.addEventListener("click", () => switchTab(btn.dataset.tab));
    });

    window.addEventListener("resize", () => {
      updatePillIndicator(true);
    });

    // 右上角一键明暗切换
    document.getElementById("btn-theme-toggle").addEventListener("click", () => {
      const current = document.documentElement.getAttribute("data-theme") || "dark";
      const next = current === "dark" ? "light" : "dark";
      state.config.theme = next;
      const themeSelect = document.getElementById("setting-theme");
      if (themeSelect) themeSelect.value = next;
      applyTheme(next);
      postCommand({
        type: "update_settings",
        theme: next,
        active_project_days: Number(state.config.active_project_days) || 7,
        old_installer_days: Number(state.config.old_installer_days) || 30,
        check_updates_on_launch: state.config.check_updates_on_launch !== false,
      });
    });

    // 软件卸载顶栏静态控件（搜索框独立常驻，绝不在 render 时覆写输入）
    const uninstallSearch = document.getElementById("uninstall-search-input");
    if (uninstallSearch) {
      uninstallSearch.addEventListener("input", () => {
        renderUninstallPanel();
      });
    }
    const uninstallRefresh = document.getElementById("btn-uninstall-refresh");
    if (uninstallRefresh) {
      uninstallRefresh.addEventListener("click", () => {
        state.appInspects.clear();
        state.expandedAppIds.clear();
        state.selected.uninstall.clear();
        renderSelectionActionBar();
        triggerListApps();
      });
    }

    // 白名单顶栏静态控件
    document.getElementById("btn-whitelist-pick").addEventListener("click", () => {
      postCommand({ type: "pick_folder", target_field: "whitelist-path-input" });
    });
    document.getElementById("btn-whitelist-add").addEventListener("click", () => {
      const input = document.getElementById("whitelist-path-input");
      const path = input.value.trim();
      if (!path) {
        state.errors.whitelist = "请输入或选择要加入白名单的绝对路径";
        renderBanners("whitelist");
        return;
      }
      state.errors.whitelist = null;
      renderBanners("whitelist");
      postCommand({ type: "add_whitelist", path });
      input.value = "";
    });

    // 诊断与设置静态控件
    document.getElementById("btn-diag-refresh").addEventListener("click", () => {
      postCommand({ type: "load_diagnostics" });
    });
    document.getElementById("btn-diag-open-dir").addEventListener("click", () => {
      postCommand({ type: "open_logs_dir" });
    });
    document.getElementById("btn-diag-copy").addEventListener("click", () => {
      const text = state.diagnosticsReport || "(暂无诊断报告内容)";
      copyText(text, "diagnostics", "已将脱敏诊断报告复制到剪贴板");
    });
    document.getElementById("btn-diag-export").addEventListener("click", () => {
      postCommand({ type: "export_diagnostics" });
    });
    document.getElementById("btn-open-fda").addEventListener("click", () => {
      postCommand({ type: "open_fda_settings" });
    });
    document.getElementById("btn-save-settings").addEventListener("click", () => {
      const theme = document.getElementById("setting-theme").value;
      const activeDays = Math.max(
        0,
        parseInt(document.getElementById("setting-active-days").value, 10) || 0,
      );
      const instDays = Math.max(
        0,
        parseInt(document.getElementById("setting-installer-days").value, 10) || 0,
      );
      const autoUpdateEl = document.getElementById("setting-auto-update");
      const checkUpdatesOnLaunch = autoUpdateEl ? Boolean(autoUpdateEl.checked) : true;
      const trayToggleEl = document.getElementById("setting-minimize-to-tray");
      const minimizeToTray = trayToggleEl ? Boolean(trayToggleEl.checked) : true;
      state.purgeOpts.activeDays = activeDays;
      state.cleanOpts.installerDays = instDays;
      applyTheme(theme);
      postCommand({
        type: "update_settings",
        theme,
        active_project_days: activeDays,
        old_installer_days: instDays,
        check_updates_on_launch: checkUpdatesOnLaunch,
        minimize_to_tray: minimizeToTray,
      });
    });

    const selfUninsOpen = document.getElementById("btn-self-uninstall-open");
    const selfUninsCancel = document.getElementById("btn-self-uninstall-cancel");
    const selfUninsConfirm = document.getElementById("btn-self-uninstall-confirm");
    if (selfUninsOpen) {
      selfUninsOpen.addEventListener("click", () => {
        state.selfUninstallConfirmOpen = !state.selfUninstallConfirmOpen;
        renderSelfUninstallCard();
      });
    }
    if (selfUninsCancel) {
      selfUninsCancel.addEventListener("click", () => {
        state.selfUninstallConfirmOpen = false;
        renderSelfUninstallCard();
      });
    }
    if (selfUninsConfirm) {
      selfUninsConfirm.addEventListener("click", () => {
        const removeEl = document.getElementById("self-uninstall-remove-data");
        const removeUserData = removeEl ? Boolean(removeEl.checked) : false;
        state.errors.diagnostics = null;
        state.selfUninstalling = true;
        renderBanners("diagnostics");
        renderSelfUninstallCard();
        postCommand({ type: "self_uninstall", remove_user_data: removeUserData });
      });
    }

    // 底部确认条与二次确认弹窗
    document.getElementById("btn-clear-selection").addEventListener("click", () => {
      const scope = state.activeTab;
      if (state.selected[scope]) {
        state.selected[scope].clear();
        refreshScopeListCheckboxes(scope);
        renderSelectionActionBar();
      }
    });
    document.getElementById("btn-open-confirm").addEventListener("click", openConfirmModal);
    document.getElementById("btn-modal-close").addEventListener("click", closeConfirmModal);
    document.getElementById("btn-confirm-cancel").addEventListener("click", closeConfirmModal);
    document
      .getElementById("confirm-permanent-check")
      .addEventListener("change", updateConfirmModalMode);
    document.getElementById("btn-confirm-execute").addEventListener("click", executeConfirmedDelete);

    document.addEventListener("keydown", (ev) => {
      if (ev.key === "Escape" && state.pendingConfirm) {
        closeConfirmModal();
      }
    });

    // 悬停双向联动（树图色块 ↔ 左侧目录列表）
    document.body.addEventListener("mouseover", (ev) => {
      const hoverEl = ev.target.closest("[data-hover-id]");
      if (hoverEl) {
        setLinkedHover(hoverEl.dataset.hoverId);
      }
    });
    document.body.addEventListener("mouseout", (ev) => {
      const hoverEl = ev.target.closest("[data-hover-id]");
      if (!hoverEl) return;
      const related = ev.relatedTarget && ev.relatedTarget.closest && ev.relatedTarget.closest("[data-hover-id]");
      if (!related || related.dataset.hoverId !== hoverEl.dataset.hoverId) {
        setLinkedHover(null);
      }
    });

    // 动态数字输入框同步（智能清理天数 / 项目清理活跃保护天数）
    document.body.addEventListener("input", (ev) => {
      if (ev.target.id === "clean-days-inline") {
        state.cleanOpts.installerDays = Math.max(0, parseInt(ev.target.value, 10) || 0);
      } else if (ev.target.id === "purge-days-inline") {
        state.purgeOpts.activeDays = Math.max(0, parseInt(ev.target.value, 10) || 0);
      }
    });

    // 统一点击委托
    document.body.addEventListener("click", (ev) => {
      // 复选框及卡片内嵌入式输入框不触发外层卡片开关
      if (ev.target.closest(".row-checkbox") || ev.target.closest("[data-stop-card-toggle]")) return;

      const toggleCard = ev.target.closest("[data-toggle-clean-opt]");
      if (toggleCard && toggleCard.tagName !== "BUTTON") {
        const key = toggleCard.dataset.toggleCleanOpt;
        state.cleanOpts[key] = !state.cleanOpts[key];
        renderCleanHero();
        return;
      }

      const btn = ev.target.closest("button");
      if (btn) {
        if (btn.dataset.stopScan) {
          postCommand({ type: "cancel_scan" });
          return;
        }
        if (btn.dataset.openPicker) {
          postCommand({ type: "pick_folder", target_field: btn.dataset.openPicker });
          return;
        }
        if (btn.dataset.analyzePickPath) {
          setAnalyzeTargetPath(btn.dataset.analyzePickPath);
          renderAnalyzeHero();
          return;
        }
        if (btn.dataset.startAnalyze) {
          triggerAnalyzeScan();
          return;
        }
        if (btn.dataset.analyzeReset) {
          state.analyzeView = null;
          state.selected.analyze.clear();
          detachTreemapObserver();
          renderAnalyzeHero();
          renderSelectionActionBar();
          return;
        }
        if (btn.dataset.analyzeSubview) {
          state.analyzeSubView = btn.dataset.analyzeSubview;
          renderAnalyzeView();
          return;
        }
        if (btn.dataset.browseNode !== undefined) {
          const nodeId = parseInt(btn.dataset.browseNode, 10);
          if (!Number.isNaN(nodeId)) {
            postCommand({ type: "browse_analyze_node", node_id: nodeId });
          }
          return;
        }
        if (btn.dataset.toggleCleanOpt) {
          const key = btn.dataset.toggleCleanOpt;
          state.cleanOpts[key] = !state.cleanOpts[key];
          renderCleanHero();
          return;
        }
        if (btn.dataset.togglePurgeOpt) {
          const key = btn.dataset.togglePurgeOpt;
          state.purgeOpts[key] = !state.purgeOpts[key];
          renderPurgeHero();
          return;
        }
        if (btn.dataset.startClean) {
          triggerCleanScan();
          return;
        }
        if (btn.dataset.startPurge) {
          triggerPurgeScan();
          return;
        }
        if (btn.dataset.resetScope) {
          const sc = btn.dataset.resetScope;
          state.selected[sc].clear();
          if (sc === "clean") {
            state.cleanReport = null;
            renderCleanHero();
          } else if (sc === "purge") {
            state.purgeReport = null;
            renderPurgeHero();
          }
          renderSelectionActionBar();
          return;
        }
        if (btn.dataset.rescanScope) {
          if (btn.dataset.rescanScope === "clean") triggerCleanScan();
          else if (btn.dataset.rescanScope === "purge") triggerPurgeScan();
          return;
        }
        if (btn.dataset.revealPath) {
          postCommand({ type: "reveal_path", path: btn.dataset.revealPath });
          return;
        }
        if (btn.dataset.whitelistPath) {
          postCommand({ type: "add_whitelist", path: btn.dataset.whitelistPath });
          return;
        }
        if (btn.dataset.removeWhitelist) {
          postCommand({ type: "remove_whitelist", path: btn.dataset.removeWhitelist });
          return;
        }
        if (btn.dataset.checkUpdates || btn.id === "btn-check-updates") {
          state.errors.diagnostics = null;
          state.notices.diagnostics = null;
          state.update.checking = true;
          state.update.downloaded = null;
          renderBanners("diagnostics");
          renderUpdateCard();
          postCommand({ type: "check_updates", manual: true });
          return;
        }
        if (btn.dataset.applyUpdate) {
          state.errors.diagnostics = null;
          state.notices.diagnostics = null;
          state.update.downloading = true;
          state.update.downloaded = null;
          state.update.progress = null;
          renderBanners("diagnostics");
          renderUpdateCard();
          postCommand({ type: "apply_update" });
          return;
        }
        if (btn.dataset.openReleaseUrl) {
          postCommand({ type: "open_release_url", url: btn.dataset.openReleaseUrl });
          return;
        }
        if (btn.dataset.openFda) {
          postCommand({ type: "open_fda_settings" });
          return;
        }
        if (btn.dataset.copyError) {
          const scope = btn.dataset.copyError;
          if (state.errors[scope]) {
            copyText(state.errors[scope], scope, "错误信息已复制到剪贴板");
          }
          return;
        }
        if (btn.dataset.dismissError) {
          const scope = btn.dataset.dismissError;
          state.errors[scope] = null;
          renderBanners(scope);
          return;
        }
        if (btn.dataset.dismissNotice) {
          const scope = btn.dataset.dismissNotice;
          state.notices[scope] = null;
          renderBanners(scope);
          return;
        }
        if (btn.dataset.selectSafe) {
          const scope = btn.dataset.selectSafe;
          const report = scope === "purge" ? state.purgeReport : state.cleanReport;
          if (report) {
            applyCleanSelectionDefaults(scope, report.candidates);
            refreshScopeListCheckboxes(scope);
            renderSelectionActionBar();
          }
          return;
        }
        if (btn.dataset.selectAll) {
          const scope = btn.dataset.selectAll;
          const report = scope === "purge" ? state.purgeReport : state.cleanReport;
          if (report) {
            const map = state.selected[scope];
            map.clear();
            for (const c of report.candidates) {
              map.set(c.path, { path: c.path, size_bytes: c.size_bytes });
            }
            refreshScopeListCheckboxes(scope);
            renderSelectionActionBar();
          }
          return;
        }
        if (btn.dataset.refreshApps) {
          triggerListApps();
          return;
        }
        if (btn.dataset.uninstallSort) {
          state.uninstallSort = btn.dataset.uninstallSort;
          renderUninstallPanel();
          return;
        }
        if (btn.dataset.statusSort) {
          state.statusProcSort = btn.dataset.statusSort;
          renderStatusPanel();
          return;
        }
        if (btn.dataset.launchNativeUninstall) {
          postCommand({
            type: "launch_native_uninstaller",
            app_id: btn.dataset.launchNativeUninstall,
          });
          return;
        }
        if (btn.dataset.openUninstallConfirm) {
          openConfirmModal();
          return;
        }
        if (btn.dataset.appSelectMain) {
          const inspect = state.appInspects.get(btn.dataset.appSelectMain);
          if (inspect) {
            for (const it of inspect.items) {
              if (it.kind === "application") {
                state.selected.uninstall.set(it.path, { path: it.path, size_bytes: it.size_bytes });
              } else {
                state.selected.uninstall.delete(it.path);
              }
            }
            refreshScopeListCheckboxes("uninstall");
            renderSelectionActionBar();
          }
          return;
        }
        if (btn.dataset.appSelectAll) {
          const inspect = state.appInspects.get(btn.dataset.appSelectAll);
          if (inspect) {
            for (const it of inspect.items) {
              state.selected.uninstall.set(it.path, { path: it.path, size_bytes: it.size_bytes });
            }
            refreshScopeListCheckboxes("uninstall");
            renderSelectionActionBar();
          }
          return;
        }
        if (btn.dataset.appSelectNone) {
          const inspect = state.appInspects.get(btn.dataset.appSelectNone);
          if (inspect) {
            for (const it of inspect.items) {
              state.selected.uninstall.delete(it.path);
            }
            refreshScopeListCheckboxes("uninstall");
            renderSelectionActionBar();
          }
          return;
        }
        if (btn.dataset.selectNone) {
          const scope = btn.dataset.selectNone;
          if (state.selected[scope]) {
            state.selected[scope].clear();
            refreshScopeListCheckboxes(scope);
            renderSelectionActionBar();
          }
          return;
        }
      }

      // 点击树图色块下钻或切到 Top 大文件
      const tile = ev.target.closest(".treemap-tile");
      if (tile) {
        if (tile.dataset.tileBrowse !== undefined) {
          const nodeId = parseInt(tile.dataset.tileBrowse, 10);
          if (!Number.isNaN(nodeId)) {
            postCommand({ type: "browse_analyze_node", node_id: nodeId });
          }
          return;
        }
        if (tile.dataset.analyzeSubview) {
          state.analyzeSubView = tile.dataset.analyzeSubview;
          renderAnalyzeView();
          return;
        }
      }

      // 点击软件卸载行展开/收起关联残留核对抽屉
      const appRow = ev.target.closest("[data-toggle-app-id]");
      if (appRow) {
        const appId = appRow.dataset.toggleAppId;
        if (state.expandedAppIds.has(appId)) {
          state.expandedAppIds.delete(appId);
          renderUninstallPanel();
        } else {
          state.expandedAppIds.add(appId);
          if (!state.appInspects.has(appId) && !state.loadingAppIds.has(appId)) {
            state.loadingAppIds.add(appId);
            postCommand({ type: "inspect_app", app_id: appId });
          }
          renderUninstallPanel();
        }
        return;
      }

      // 点击左侧目录列表行下钻
      const railRow = ev.target.closest(".rail-row");
      if (railRow && railRow.dataset.rowBrowse !== undefined) {
        const nodeId = parseInt(railRow.dataset.rowBrowse, 10);
        if (!Number.isNaN(nodeId)) {
          postCommand({ type: "browse_analyze_node", node_id: nodeId });
        }
      }
    });

    // 勾选框同步（联动 Analyze 左侧目录与右侧树图色块）
    document.body.addEventListener("change", (ev) => {
      const cb = ev.target;
      if (!cb || !cb.classList || !cb.classList.contains("row-checkbox")) return;
      const scope = cb.dataset.selectScope;
      const path = cb.dataset.path;
      const size = Number(cb.dataset.size) || 0;
      if (!scope || !path || !state.selected[scope]) return;

      if (cb.checked) {
        state.selected[scope].set(path, { path, size_bytes: size });
      } else {
        state.selected[scope].delete(path);
      }
      refreshScopeListCheckboxes(scope);
      renderSelectionActionBar();
    });
  }

  document.addEventListener("DOMContentLoaded", () => {
    bindStaticEvents();
    applyTheme(state.config.theme);
    renderAnalyzeHero();
    renderCleanHero();
    renderPurgeHero();
    renderUninstallPanel();
    renderWhitelistPanel();
    renderDiagnosticsPanel();
    requestAnimationFrame(() => updatePillIndicator(true));
    postCommand({ type: "init" });
  });
})();
