(() => {
  "use strict";

  // 严禁在 render*() 中覆写静态表单输入框的值；所有勾选状态由独立集合维护
  const state = {
    activeTab: "analyze",
    initialized: false,
    os: "macos",
    arch: "",
    version: "0.1.0",
    trashLabel: "废纸篓",
    dataDir: "",
    logsDir: "",
    fdaSettingsUrl: null,
    config: {
      theme: "system",
      active_project_days: 7,
      old_installer_days: 30,
      whitelist: { entries: [] },
    },
    scanningScope: null,
    analyzeProgress: null,
    analyzeView: null,
    purgeReport: null,
    cleanReport: null,
    diagnosticsReport: "",
    appLogs: [],
    opLogs: [],
    selected: {
      analyze: new Map(), // path -> { path, size_bytes }
      purge: new Map(),
      clean: new Map(),
    },
    errors: {
      global: null,
      analyze: null,
      purge: null,
      clean: null,
      whitelist: null,
      diagnostics: null,
    },
    notices: {
      analyze: null,
      purge: null,
      clean: null,
      whitelist: null,
      diagnostics: null,
    },
    pendingConfirm: null,
  };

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
    return `${val.toFixed(2)} ${units[idx]}`;
  }

  function escapeHtml(text) {
    return String(text ?? "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#39;");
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

  function resolveEffectiveTheme(mode) {
    if (mode === "light" || mode === "dark") return mode;
    const prefersDark =
      window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches;
    return prefersDark ? "dark" : "light";
  }

  const SUN_ICON_SVG =
    '<svg viewBox="0 0 20 20" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.7"><circle cx="10" cy="10" r="3.5" /><path d="M10 2.5v2M10 15.5v2M2.5 10h2M15.5 10h2M4.7 4.7l1.4 1.4M13.9 13.9l1.4 1.4M15.3 4.7l-1.4 1.4M6.1 13.9l-1.4 1.4" stroke-linecap="round" /></svg>';
  const MOON_ICON_SVG =
    '<svg viewBox="0 0 20 20" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.7"><path d="M15.8 12.6A6.5 6.5 0 0 1 7.4 4.2a6.6 6.6 0 1 0 8.4 8.4z" stroke-linejoin="round" /></svg>';
  const CHEVRON_RIGHT_SVG =
    '<svg class="row-chevron" viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.8" aria-hidden="true"><path d="M6 3.5L10.5 8 6 12.5" stroke-linecap="round" stroke-linejoin="round" /></svg>';

  function applyTheme(mode) {
    const effective = resolveEffectiveTheme(mode);
    document.documentElement.setAttribute("data-theme", effective);
    const label = document.getElementById("theme-toggle-label");
    const iconWrap = document.getElementById("theme-icon-wrap");
    if (label) {
      label.textContent = effective === "dark" ? "深色主题" : "浅色主题";
    }
    if (iconWrap) {
      iconWrap.innerHTML = effective === "dark" ? MOON_ICON_SVG : SUN_ICON_SVG;
    }
  }

  function switchTab(tab) {
    if (state.activeTab === tab) return;
    if (state.scanningScope && state.scanningScope !== tab) {
      postCommand({ type: "cancel_scan" });
    }
    state.activeTab = tab;

    document.querySelectorAll(".nav-item").forEach((btn) => {
      btn.classList.toggle("active", btn.dataset.tab === tab);
    });
    document.querySelectorAll(".panel").forEach((panel) => {
      panel.classList.toggle("active", panel.dataset.panel === tab);
    });

    if (tab === "diagnostics") {
      postCommand({ type: "load_diagnostics" });
    }
    renderSelectionActionBar();
  }

  function renderBanners(scope) {
    const errSlot = document.getElementById(`${scope}-error-slot`);
    if (errSlot) {
      const errMsg = state.errors[scope];
      if (errMsg) {
        errSlot.innerHTML = `
          <div class="banner banner-error" role="alert">
            <div class="banner-text"><strong>错误：</strong>${escapeHtml(errMsg)}</div>
            <div class="banner-actions">
              <button class="btn btn-xs btn-secondary" type="button" data-copy-error="${scope}">复制报错</button>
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
    const startBtn = document.getElementById(`btn-${scope}-start`);
    const stopBtn = document.getElementById(`btn-${scope}-stop`);
    const progSlot = document.getElementById(`${scope}-progress-slot`);

    if (startBtn) startBtn.disabled = Boolean(state.scanningScope);
    if (stopBtn) stopBtn.classList.toggle("hidden", !isRunning);

    if (!progSlot) return;
    if (!isRunning) {
      progSlot.classList.add("hidden");
      progSlot.innerHTML = "";
      return;
    }

    progSlot.classList.remove("hidden");
    let detail = "正在并发扫描文件树，绝不修改任何文件…";
    if (scope === "analyze" && state.analyzeProgress) {
      const p = state.analyzeProgress;
      detail = `已扫描 ${p.scanned_files.toLocaleString()} 个文件 · ${p.scanned_dirs.toLocaleString()} 个目录 · 物理占用 ${formatBytes(p.total_physical_bytes)}`;
    } else if (scope === "purge") {
      detail = "正在按项目特征扫描构建产物，自动跳过白名单与符号链接…";
    } else if (scope === "clean") {
      detail = "正在只读预演旧安装包与安全用户级缓存…";
    }

    progSlot.innerHTML = `
      <div class="progress-strip">
        <div class="progress-row">
          <span>${escapeHtml(detail)}</span>
          <span class="badge badge-safe">扫描中</span>
        </div>
        <div class="progress-track"><div class="progress-bar-indeterminate"></div></div>
      </div>`;
  }

  function renderAnalyzeView() {
    const container = document.getElementById("analyze-content");
    const view = state.analyzeView;
    if (!view) return;

    const selectedMap = state.selected.analyze;
    const crumbsHtml = view.breadcrumbs
      .map((c, idx) => {
        const isLast = idx === view.breadcrumbs.length - 1;
        const sep = idx > 0 ? '<span class="crumb-sep">/</span>' : "";
        return `${sep}<button type="button" class="crumb-btn ${isLast ? "current" : ""}" data-browse-node="${c.id}">${escapeHtml(c.name)}</button>`;
      })
      .join("");

    const fdaBanner =
      view.access_denied_count > 0
        ? `<div class="surface-card">
            <div class="card-head">
              <div>
                <h2 class="card-title">有 ${view.access_denied_count} 处路径因权限受限已安全跳过</h2>
                <p class="card-sub">${
                  state.os === "macos"
                    ? "受 macOS 隐私保护限制的目录未计入 0 字节误报；如需完整扫描可授权「完全磁盘访问权限」。"
                    : "需管理员权限的系统目录已自动跳过，绝不强行提权或崩溃。"
                }</p>
              </div>
              ${
                state.os === "macos"
                  ? '<button class="btn btn-secondary btn-sm" type="button" data-open-fda="1">打开系统权限设置</button>'
                  : ""
              }
            </div>
          </div>`
        : "";

    const childRows =
      view.children.length === 0
        ? '<p class="card-sub">当前目录下没有更深层子目录。</p>'
        : view.children
            .map((child) => {
              const isProtected = Boolean(child.is_protected);
              const checked = !isProtected && selectedMap.has(child.path) ? "checked" : "";
              const disabledAttr = isProtected
                ? 'disabled title="命中防误删保护规则，禁止删除"'
                : "";
              const pct = Math.max(0, Math.min(100, child.share_percent));
              const protectedTag = isProtected
                ? '<span class="badge-protected">受保护</span>'
                : "";
              return `
                <div class="data-row ${isProtected ? "row-protected" : ""}">
                  <input class="row-checkbox" type="checkbox" ${checked} ${disabledAttr}
                    data-select-scope="analyze"
                    data-path="${escapeHtml(child.path)}"
                    data-size="${child.physical_bytes}" />
                  <div class="row-main">
                    <div class="row-title-line">
                      <button type="button" class="row-name-link" data-browse-node="${child.id}" title="点击下钻查看下级目录">${escapeHtml(child.name)}/${CHEVRON_RIGHT_SVG}</button>
                      <span class="badge badge-neutral">${child.file_count.toLocaleString()} 个文件</span>
                      ${protectedTag}
                    </div>
                    <div class="bar-track"><div class="bar-fill" style="width:${pct.toFixed(1)}%"></div></div>
                  </div>
                  <div class="row-size mono">
                    ${formatBytes(child.physical_bytes)}
                    <span class="row-pct">${pct.toFixed(1)}%</span>
                  </div>
                  <div class="row-actions">
                    <button class="btn btn-xs btn-ghost" type="button" data-reveal-path="${escapeHtml(child.path)}">定位</button>
                    ${
                      isProtected
                        ? ""
                        : `<button class="btn btn-xs btn-ghost" type="button" data-whitelist-path="${escapeHtml(child.path)}">白名单</button>`
                    }
                  </div>
                </div>`;
            })
            .join("");

    const topFileRows =
      view.top_files.length === 0
        ? '<p class="card-sub">未发现可计入物理占用的文件。</p>'
        : view.top_files
            .slice(0, 50)
            .map((file) => {
              const checked = selectedMap.has(file.path) ? "checked" : "";
              return `
                <div class="data-row">
                  <input class="row-checkbox" type="checkbox" ${checked}
                    data-select-scope="analyze"
                    data-path="${escapeHtml(file.path)}"
                    data-size="${file.physical_bytes}" />
                  <div class="row-main">
                    <div class="row-name mono" title="${escapeHtml(file.path)}">${escapeHtml(file.path)}</div>
                    <div class="row-sub">逻辑大小 ${formatBytes(file.logical_bytes)}</div>
                  </div>
                  <div class="row-size mono">${formatBytes(file.physical_bytes)}</div>
                  <div class="row-actions">
                    <button class="btn btn-xs btn-ghost" type="button" data-reveal-path="${escapeHtml(file.path)}">定位</button>
                    <button class="btn btn-xs btn-ghost" type="button" data-whitelist-path="${escapeHtml(file.path)}">白名单</button>
                  </div>
                </div>`;
            })
            .join("");

    const skippedTotal = view.cloud_placeholder_count + view.skipped_symlinks;
    container.innerHTML = `
      <div class="metrics-grid">
        <div class="metric-tile">
          <span class="metric-label">本地物理占用</span>
          <span class="metric-value metric-value-primary mono">${formatBytes(view.total_physical_bytes)}</span>
          <span class="metric-sub">逻辑大小 ${formatBytes(view.total_logical_bytes)}</span>
        </div>
        <div class="metric-tile">
          <span class="metric-label">扫描对象</span>
          <span class="metric-value mono">${view.total_files.toLocaleString()}</span>
          <span class="metric-sub">${view.total_dirs.toLocaleString()} 个目录 · 耗时 ${view.duration_ms} ms</span>
        </div>
        <div class="metric-tile">
          <span class="metric-label">硬链接去重</span>
          <span class="metric-value ${view.hardlink_dedup_count === 0 ? "metric-value-muted" : ""} mono">${view.hardlink_dedup_count.toLocaleString()}</span>
          <span class="metric-sub">避免同一数据重复统计</span>
        </div>
        <div class="metric-tile">
          <span class="metric-label">安全隔离跳过</span>
          <span class="metric-value ${skippedTotal === 0 ? "metric-value-muted" : ""} mono">${skippedTotal.toLocaleString()}</span>
          <span class="metric-sub">云端占位 ${view.cloud_placeholder_count} · 符号链接 ${view.skipped_symlinks}</span>
        </div>
      </div>

      ${fdaBanner}

      <section class="surface-card">
        <div class="card-head">
          <div class="breadcrumbs">${crumbsHtml}</div>
          <span class="card-sub mono">当前层 ${formatBytes(view.current_physical_bytes)} · 共 ${view.total_children_count} 个子目录</span>
        </div>
        <div class="data-list">${childRows}</div>
      </section>

      <section class="surface-card">
        <div class="card-head">
          <h2 class="card-title">Top 大文件排行（前 ${Math.min(50, view.top_files.length)} 项）</h2>
          <span class="card-sub">勾选后默认移入${escapeHtml(state.trashLabel)}</span>
        </div>
        <div class="data-list">${topFileRows}</div>
      </section>`;
  }

  function renderCandidatePanel(scope, report, emptyTitle, emptyDesc) {
    const container = document.getElementById(`${scope}-content`);
    if (!report) return;

    const selectedMap = state.selected[scope];
    if (report.candidates.length === 0) {
      container.innerHTML = `
        <div class="empty-state">
          <h2 class="empty-title">${escapeHtml(emptyTitle)}</h2>
          <p class="empty-desc">${escapeHtml(emptyDesc)}${
            report.protected_skipped.length > 0
              ? `（已按白名单/安全规则跳过 ${report.protected_skipped.length} 项受保护路径）`
              : ""
          }</p>
        </div>`;
      return;
    }

    const rowsHtml = report.candidates
      .map((item) => {
        const checked = selectedMap.has(item.path) ? "checked" : "";
        const badgeClass =
          item.risk === "safe"
            ? "badge-safe"
            : item.risk === "caution"
              ? "badge-caution"
              : "badge-review";
        const badgeText =
          item.risk === "safe" ? "安全可清" : item.risk === "caution" ? "高关注" : "需人工核对";

        return `
          <div class="data-row">
            <input class="row-checkbox" type="checkbox" ${checked}
              data-select-scope="${scope}"
              data-path="${escapeHtml(item.path)}"
              data-size="${item.size_bytes}" />
            <div class="row-main">
              <div class="row-title-line">
                <span class="badge ${badgeClass}">${badgeText}</span>
                <span class="row-name mono" title="${escapeHtml(item.path)}">${escapeHtml(item.path)}</span>
              </div>
              <div class="row-sub">${escapeHtml(item.reason)}</div>
            </div>
            <div class="row-size mono">${formatBytes(item.size_bytes)}</div>
            <div class="row-actions">
              <button class="btn btn-xs btn-ghost" type="button" data-reveal-path="${escapeHtml(item.path)}">定位</button>
              <button class="btn btn-xs btn-ghost" type="button" data-whitelist-path="${escapeHtml(item.path)}">白名单</button>
            </div>
          </div>`;
      })
      .join("");

    const defaultCount = report.candidates.filter((c) => c.default_selected).length;
    const defaultBytes = report.candidates
      .filter((c) => c.default_selected)
      .reduce((sum, c) => sum + (Number(c.size_bytes) || 0), 0);
    const totalBytes = report.candidates.reduce(
      (sum, c) => sum + (Number(c.size_bytes) || 0),
      0,
    );

    container.innerHTML = `
      <div class="metrics-grid">
        <div class="metric-tile">
          <span class="metric-label">总可释放空间</span>
          <span class="metric-value metric-value-primary mono">${formatBytes(totalBytes)}</span>
          <span class="metric-sub">均已通过防误删安全校验</span>
        </div>
        <div class="metric-tile">
          <span class="metric-label">默认推荐勾选</span>
          <span class="metric-value mono">${formatBytes(defaultBytes)}</span>
          <span class="metric-sub">共 ${defaultCount} 项安全项 · 其余需手动核对</span>
        </div>
        <div class="metric-tile">
          <span class="metric-label">发现候选项</span>
          <span class="metric-value mono">${report.candidates.length}</span>
          <span class="metric-sub">耗时 ${report.duration_ms} ms</span>
        </div>
        <div class="metric-tile">
          <span class="metric-label">受保护已跳过</span>
          <span class="metric-value ${report.protected_skipped.length === 0 ? "metric-value-muted" : ""} mono">${report.protected_skipped.length}</span>
          <span class="metric-sub">白名单与高危区双层拦截</span>
        </div>
      </div>

      <section class="surface-card">
        <div class="list-toolbar">
          <h2 class="card-title">预演清单（按体积降序）</h2>
          <div class="list-toolbar-actions">
            <button class="seg-btn" type="button" data-select-safe="${scope}">仅选安全项</button>
            <button class="seg-btn" type="button" data-select-all="${scope}">全选</button>
            <button class="seg-btn" type="button" data-select-none="${scope}">全不选</button>
          </div>
        </div>
        <div class="data-list">${rowsHtml}</div>
      </section>`;
  }

  function renderWhitelistPanel() {
    const entries = (state.config.whitelist && state.config.whitelist.entries) || [];
    const countBadge = document.getElementById("nav-whitelist-count");
    if (countBadge) countBadge.textContent = String(entries.length);

    const container = document.getElementById("whitelist-content");
    if (!container) return;

    if (entries.length === 0) {
      container.innerHTML = `
        <div class="empty-state">
          <h2 class="empty-title">暂无自定义白名单</h2>
          <p class="empty-desc">系统核心区、桌面/文档/下载根目录本体以及 .git / .ssh 已内置硬编码保护；如有不想被清理的特定项目或缓存，可在此添加。</p>
        </div>`;
      return;
    }

    const rows = entries
      .map(
        (path) => `
        <div class="data-row" style="grid-template-columns: minmax(0, 1fr) auto;">
          <div class="row-main">
            <div class="row-name mono" title="${escapeHtml(path)}">${escapeHtml(path)}</div>
            <div class="row-sub">扫描跳过且执行前由 PathGuard 二次拦截</div>
          </div>
          <div class="row-actions">
            <button class="btn btn-xs btn-ghost" type="button" data-reveal-path="${escapeHtml(path)}">定位</button>
            <button class="btn btn-xs btn-danger-soft" type="button" data-remove-whitelist="${escapeHtml(path)}">移除</button>
          </div>
        </div>`,
      )
      .join("");

    container.innerHTML = `
      <section class="surface-card">
        <div class="card-head">
          <h2 class="card-title">已保护路径（${entries.length} 项）</h2>
          <span class="badge badge-safe">双层强拦截生效中</span>
        </div>
        <div class="data-list">${rows}</div>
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
        meta.textContent = `MintDisk v${state.version} · ${osLabel}${state.arch ? ` (${state.arch})` : ""} · 数据目录 ${state.dataDir}`;
      } else {
        meta.textContent = `MintDisk v${state.version} · 本地防误删引擎就绪`;
      }
    }

    const fdaCard = document.getElementById("mac-fda-card");
    if (fdaCard) {
      fdaCard.classList.toggle("hidden", state.os !== "macos");
    }
  }

  function renderSelectionActionBar() {
    const bar = document.getElementById("selection-action-bar");
    const summaryEl = document.getElementById("action-bar-summary");
    const hintEl = document.getElementById("action-bar-mode-hint");
    const confirmBtn = document.getElementById("btn-open-confirm");
    if (!bar) return;

    const scope = state.activeTab;
    if (!state.selected[scope]) {
      bar.classList.add("hidden");
      return;
    }

    const map = state.selected[scope];
    if (map.size === 0) {
      bar.classList.add("hidden");
      return;
    }

    let totalBytes = 0;
    for (const item of map.values()) {
      totalBytes += Number(item.size_bytes) || 0;
    }

    summaryEl.textContent = `共选中 ${map.size} 项 · 预计释放 ${formatBytes(totalBytes)}`;
    hintEl.textContent = `默认将安全移入系统${state.trashLabel}，随时可还原，并写入操作审计日志`;
    confirmBtn.textContent = `移入${state.trashLabel}`;
    bar.classList.remove("hidden");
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
          `<li><span>${escapeHtml(it.path)}</span><strong>${formatBytes(it.size_bytes)}</strong></li>`,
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
      summaryBox.textContent = `高风险永久删除：共选中 ${pending.items.length} 项，预计释放 ${formatBytes(pending.totalBytes)}，删除后无法从${state.trashLabel}恢复！`;
      execBtn.className = "btn btn-danger";
      execBtn.textContent = "确认永久删除";
    } else {
      summaryBox.style.background = "var(--accent-soft)";
      summaryBox.style.color = "var(--accent-ink)";
      summaryBox.textContent = `共选中 ${pending.items.length} 项，预计释放 ${formatBytes(pending.totalBytes)}，将安全移入系统${state.trashLabel}。`;
      execBtn.className = "btn btn-primary";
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

  function handleDeleteComplete(scope, report) {
    const deletedSet = new Set(
      report.outcomes.filter((o) => o.status === "deleted").map((o) => o.path),
    );
    const failedItems = report.outcomes.filter((o) => o.status !== "deleted");

    // 从勾选集合和当前展示清单中剔除已成功清理的条目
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
      renderCandidatePanel("purge", state.purgeReport, "所选构建产物已全部清理完毕", "如需重新检查可再次扫描。");
    } else if (scope === "clean" && state.cleanReport) {
      state.cleanReport.candidates = state.cleanReport.candidates.filter(
        (c) => !deletedSet.has(c.path),
      );
      recalcReportTotals(state.cleanReport);
      renderCandidatePanel("clean", state.cleanReport, "所选条目已全部清理完毕", "如需重新检查可再次扫描。");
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
      }${report.failed > 0 ? `，失败跳过 ${report.failed} 项` : ""}。完整记录已写入 operations.log。`,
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

  function recalcReportTotals(report) {
    report.total_reclaimable_bytes = report.candidates.reduce(
      (sum, c) => sum + (Number(c.size_bytes) || 0),
      0,
    );
    report.default_selected_bytes = report.candidates
      .filter((c) => c.default_selected)
      .reduce((sum, c) => sum + (Number(c.size_bytes) || 0), 0);
  }

  // 接收来自 Rust 宿主推送的事件
  window.__MINTDISK_RECEIVE__ = function receiveBackendEvent(evt) {
    if (!evt || !evt.type) return;

    switch (evt.type) {
      case "init_data": {
        state.version = evt.version;
        state.os = evt.os;
        state.arch = evt.arch;
        state.trashLabel = evt.trash_label || "废纸篓";
        state.dataDir = evt.data_dir || "";
        state.logsDir = evt.logs_dir || "";
        state.fdaSettingsUrl = evt.fda_settings_url || null;
        state.config = evt.config || state.config;

        document.getElementById("app-meta").textContent = `v${state.version} · 关窗即 0 MB`;
        document.getElementById("safety-pill-text").textContent =
          `防误删开启 · 进${state.trashLabel}`;
        document.querySelectorAll(".trash-name-inline").forEach((el) => {
          el.textContent = state.trashLabel;
        });

        // 仅在首次初始化且输入框为空时填入默认路径，绝不覆盖用户手动输入
        if (!state.initialized) {
          const analyzeInput = document.getElementById("analyze-path-input");
          const purgeInput = document.getElementById("purge-path-input");
          if (analyzeInput && !analyzeInput.value) analyzeInput.value = evt.default_analyze_dir;
          if (purgeInput && !purgeInput.value) purgeInput.value = evt.default_purge_dir;

          document.getElementById("purge-days-input").value = String(
            state.config.active_project_days ?? 7,
          );
          document.getElementById("clean-days-input").value = String(
            state.config.old_installer_days ?? 30,
          );
          document.getElementById("setting-theme").value = state.config.theme || "system";
          document.getElementById("setting-active-days").value = String(
            state.config.active_project_days ?? 7,
          );
          document.getElementById("setting-installer-days").value = String(
            state.config.old_installer_days ?? 30,
          );
          state.initialized = true;
        }

        const xcodeWrap = document.getElementById("purge-xcode-wrap");
        if (xcodeWrap) {
          xcodeWrap.classList.toggle("hidden", state.os !== "macos");
          if (state.os !== "macos") {
            document.getElementById("purge-xcode-check").checked = false;
          }
        }

        applyTheme(state.config.theme);
        renderWhitelistPanel();
        renderDiagnosticsPanel();
        renderSelectionActionBar();
        break;
      }
      case "folder_picked": {
        const el = document.getElementById(evt.target_field);
        if (el) el.value = evt.path;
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
        renderCandidatePanel(
          "purge",
          evt.report,
          "未发现匹配的构建产物",
          "当前目录下没有命中项目标志文件的可清理构建垃圾。",
        );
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
        renderCandidatePanel(
          "clean",
          evt.report,
          "未发现可清理的旧安装包或安全缓存",
          "你的下载目录与内置安全缓存目前都很清爽。",
        );
        renderSelectionActionBar();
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

  function bindStaticEvents() {
    // 导航切换
    document.querySelectorAll(".nav-item").forEach((btn) => {
      btn.addEventListener("click", () => switchTab(btn.dataset.tab));
    });

    // 侧栏快速明暗切换
    document.getElementById("btn-theme-toggle").addEventListener("click", () => {
      const current = document.documentElement.getAttribute("data-theme") || "light";
      const next = current === "dark" ? "light" : "dark";
      state.config.theme = next;
      document.getElementById("setting-theme").value = next;
      applyTheme(next);
      postCommand({
        type: "update_settings",
        theme: next,
        active_project_days: Number(state.config.active_project_days) || 7,
        old_installer_days: Number(state.config.old_installer_days) || 30,
      });
    });

    // 磁盘分析
    document.getElementById("btn-analyze-pick").addEventListener("click", () => {
      postCommand({ type: "pick_folder", target_field: "analyze-path-input" });
    });
    document.getElementById("btn-analyze-start").addEventListener("click", () => {
      const path = document.getElementById("analyze-path-input").value.trim();
      if (!path) {
        state.errors.analyze = "请先选择或输入要分析的目录路径";
        renderBanners("analyze");
        return;
      }
      state.errors.analyze = null;
      state.notices.analyze = null;
      state.scanningScope = "analyze";
      state.analyzeProgress = null;
      renderBanners("analyze");
      renderScanControls("analyze");
      postCommand({ type: "start_analyze", path, top_files_limit: 100 });
    });
    document.getElementById("btn-analyze-stop").addEventListener("click", () => {
      postCommand({ type: "cancel_scan" });
    });

    // 项目清理
    document.getElementById("btn-purge-pick").addEventListener("click", () => {
      postCommand({ type: "pick_folder", target_field: "purge-path-input" });
    });
    document.getElementById("btn-purge-start").addEventListener("click", () => {
      const rawPath = document.getElementById("purge-path-input").value.trim();
      const days = Math.max(0, parseInt(document.getElementById("purge-days-input").value, 10) || 0);
      const includeXcode =
        state.os === "macos" && document.getElementById("purge-xcode-check").checked;
      if (!rawPath && !includeXcode) {
        state.errors.purge = "请至少选择一个代码目录再开始扫描";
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
    });
    document.getElementById("btn-purge-stop").addEventListener("click", () => {
      postCommand({ type: "cancel_scan" });
    });

    // 智能清理
    document.getElementById("btn-clean-start").addEventListener("click", () => {
      const includeCaches = document.getElementById("clean-caches-check").checked;
      const includeInstallers = document.getElementById("clean-installers-check").checked;
      const days = Math.max(0, parseInt(document.getElementById("clean-days-input").value, 10) || 0);
      if (!includeCaches && !includeInstallers) {
        state.errors.clean = "请至少勾选「安全应用缓存」或「下载/桌面旧安装包」其中一项";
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
        installer_days: days,
      });
    });
    document.getElementById("btn-clean-stop").addEventListener("click", () => {
      postCommand({ type: "cancel_scan" });
    });

    // 白名单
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

    // 诊断与设置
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
      applyTheme(theme);
      postCommand({
        type: "update_settings",
        theme,
        active_project_days: activeDays,
        old_installer_days: instDays,
      });
    });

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

    // 事件委托：处理动态列表行勾选、面包屑下钻、定位、白名单、批量选择与报错按钮
    document.body.addEventListener("click", (ev) => {
      const target = ev.target.closest("button");
      if (!target) return;

      if (target.dataset.browseNode !== undefined) {
        const nodeId = parseInt(target.dataset.browseNode, 10);
        if (!Number.isNaN(nodeId)) {
          postCommand({ type: "browse_analyze_node", node_id: nodeId });
        }
        return;
      }
      if (target.dataset.revealPath) {
        postCommand({ type: "reveal_path", path: target.dataset.revealPath });
        return;
      }
      if (target.dataset.whitelistPath) {
        postCommand({ type: "add_whitelist", path: target.dataset.whitelistPath });
        return;
      }
      if (target.dataset.removeWhitelist) {
        postCommand({ type: "remove_whitelist", path: target.dataset.removeWhitelist });
        return;
      }
      if (target.dataset.openFda) {
        postCommand({ type: "open_fda_settings" });
        return;
      }
      if (target.dataset.copyError) {
        const scope = target.dataset.copyError;
        if (state.errors[scope]) {
          copyText(state.errors[scope], scope, "错误信息已复制到剪贴板");
        }
        return;
      }
      if (target.dataset.dismissError) {
        const scope = target.dataset.dismissError;
        state.errors[scope] = null;
        renderBanners(scope);
        return;
      }
      if (target.dataset.dismissNotice) {
        const scope = target.dataset.dismissNotice;
        state.notices[scope] = null;
        renderBanners(scope);
        return;
      }
      if (target.dataset.selectSafe) {
        const scope = target.dataset.selectSafe;
        const report = scope === "purge" ? state.purgeReport : state.cleanReport;
        if (report) {
          applyCleanSelectionDefaults(scope, report.candidates);
          refreshScopeListCheckboxes(scope);
          renderSelectionActionBar();
        }
        return;
      }
      if (target.dataset.selectAll) {
        const scope = target.dataset.selectAll;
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
      if (target.dataset.selectNone) {
        const scope = target.dataset.selectNone;
        if (state.selected[scope]) {
          state.selected[scope].clear();
          refreshScopeListCheckboxes(scope);
          renderSelectionActionBar();
        }
      }
    });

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
      renderSelectionActionBar();
    });
  }

  function refreshScopeListCheckboxes(scope) {
    const map = state.selected[scope];
    if (!map) return;
    document
      .querySelectorAll(`.row-checkbox[data-select-scope="${scope}"]`)
      .forEach((cb) => {
        cb.checked = map.has(cb.dataset.path);
      });
  }

  document.addEventListener("DOMContentLoaded", () => {
    bindStaticEvents();
    applyTheme(state.config.theme);
    renderWhitelistPanel();
    renderDiagnosticsPanel();
    postCommand({ type: "init" });
  });
})();
